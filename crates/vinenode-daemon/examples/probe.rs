fn main() {
    let t = std::time::Instant::now();
    eprintln!("[probe] start");
    let v = vinenode_daemon::builder::env_probe(std::path::Path::new("target/test-data"));
    eprintln!("[probe] done in {:?}: {}", t.elapsed(), v);
}