// A interface web (web/view/dist) vai embutida no binário. Sem o build do front ainda,
// cria uma página provisória para o servidor compilar.
fn main() {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../view/dist");
    println!("cargo:rerun-if-changed=../view/dist");
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(&dist).expect("web/view/dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>Concord</title><p>Interface web não compilada: rode npm run build em web/view/.</p>",
        )
        .expect("index.html provisório");
    }
}
