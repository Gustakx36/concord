//! WebSocket `/api/ws`: avisos do servidor e sinalização da chamada.

use std::time::Duration;

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use concord_shared::{Activity, ChannelKind, ClientMsg, ServerMsg, Unread};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tracing::debug;

use crate::app::{caller_key, fail, App};
use crate::auth::Identity;
use crate::db::now_ms;
use crate::hub::Outbound;
use crate::sfu::SfuCmd;

pub async fn ws(State(app): State<App>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    let key = match caller_key(&headers) {
        Ok(k) => k,
        Err(e) => return e.into_response(),
    };
    let Some(me) = app.auth.resolve(&key) else {
        return fail(axum::http::StatusCode::UNAUTHORIZED, "unauthorized", "Chave inválida ou revogada.").into_response();
    };
    upgrade.max_message_size(256 * 1024).on_upgrade(move |socket| session(app, me, socket))
}

fn ready(app: &App, me: &Identity) -> ServerMsg {
    let channels = app.hub.perms().channels_for(&me.name, me.admin);
    let reads = app.db.reads_of(&me.name).unwrap_or_default();
    let last = app.db.last_message_ids().unwrap_or_default();
    let unread = channels
        .iter()
        .filter(|c| c.kind == ChannelKind::Text)
        .map(|c| Unread { channel: c.id, last_read: reads.get(&c.id).copied().unwrap_or(0), last_message: last.get(&c.id).copied().unwrap_or(0) })
        .collect();
    ServerMsg::Ready {
        me: app.hub.me_of(me),
        people: app.hub.people(&app.db, &app.auth.admin_names()),
        voice: app.hub.voice_for(&me.name, me.admin),
        channels,
        unread,
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

async fn session(app: App, me: Identity, socket: WebSocket) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Outbound>();
    let (sid, first) = app.hub.register(&me, tx.clone());
    if first {
        app.hub.broadcast_all(&ServerMsg::Presence { name: me.name.clone(), online: true });
    }
    let _ = tx.send(Outbound::Text(serde_json::to_string(&ready(&app, &me)).unwrap_or_default().into()));

    let (mut sink, mut stream) = socket.split();
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        ping.tick().await;
        loop {
            tokio::select! {
                m = rx.recv() => match m {
                    Some(Outbound::Text(t)) => {
                        if sink.send(WsMessage::Text(t.as_ref().into())).await.is_err() { break }
                    }
                    Some(Outbound::Close) | None => {
                        let _ = sink.send(WsMessage::Close(None)).await;
                        break;
                    }
                },
                _ = ping.tick() => {
                    if sink.send(WsMessage::Ping(Bytes::new())).await.is_err() { break }
                }
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        if writer.is_finished() {
            break;
        }
        match msg {
            WsMessage::Text(text) => match serde_json::from_str::<ClientMsg>(text.as_str()) {
                Ok(m) => handle(&app, &me, sid, &tx, m),
                Err(e) => debug!("ws de '{}': mensagem inválida: {e}", me.name),
            },
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
    writer.abort();
    let _ = app.sfu.send(SfuCmd::Leave { session: sid });
    if let Some((name, last, activity)) = app.hub.unregister(sid) {
        if let Some(activity) = activity {
            app.hub.broadcast_all(&ServerMsg::Activity { name: name.clone(), activity });
        }
        if last {
            app.hub.broadcast_all(&ServerMsg::Presence { name, online: false });
        }
    }
}

/// O que o app mandou como jogo atual, conferido: nome curto, início no passado recente,
/// ícone só se for um hash de verdade.
fn clean_activity(a: Activity) -> Option<Activity> {
    let name: String = a.name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(80).collect();
    if name.is_empty() {
        return None;
    }
    let now = now_ms();
    let since = a.since.clamp(now - 7 * 86_400_000, now);
    let icon = a.icon.filter(|h| h.len() == 16 && h.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
    Some(Activity { name, since, icon })
}

fn handle(app: &App, me: &Identity, session: u64, tx: &mpsc::UnboundedSender<Outbound>, msg: ClientMsg) {
    let cmd = match msg {
        ClientMsg::VoiceJoin { channel } => SfuCmd::Join { session, name: me.name.clone(), admin: me.admin, channel },
        ClientMsg::VoiceLeave => SfuCmd::Leave { session },
        ClientMsg::RtcAnswer { sdp } => SfuCmd::Answer { session, sdp },
        ClientMsg::VoiceState { muted, deafened } => SfuCmd::State { session, muted, deafened },
        ClientMsg::ScreenStart { quality, audio } => SfuCmd::ScreenStart { session, quality, audio },
        ClientMsg::ScreenStop => SfuCmd::ScreenStop { session },
        ClientMsg::Watch { user } => SfuCmd::Watch { session, user },
        ClientMsg::Unwatch { user } => SfuCmd::Unwatch { session, user },
        ClientMsg::Moderate { user, action } => SfuCmd::Moderate { session, name: me.name.clone(), admin: me.admin, user, action },
        ClientMsg::Move { user, channel } => SfuCmd::Move { session, name: me.name.clone(), admin: me.admin, user, channel },
        ClientMsg::Activity { activity } => {
            if let Some((name, activity)) = app.hub.set_activity(session, activity.and_then(clean_activity)) {
                app.hub.broadcast_all(&ServerMsg::Activity { name, activity });
            }
            return;
        }
        ClientMsg::Ping => {
            let _ = tx.send(Outbound::Text(serde_json::to_string(&ServerMsg::Pong).unwrap_or_default().into()));
            return;
        }
    };
    let _ = app.sfu.send(cmd);
}
