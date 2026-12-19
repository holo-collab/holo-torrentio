//! `holo-torrentio-service serve --data <dir>`: starts the interface, prints one line of JSON
//! (port, secret, version), and ends on `POST stop` or when its input reaches end of file.

use std::{io::Read, path::PathBuf};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut data: Option<PathBuf> = None;
    let mut serve = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "serve" => serve = true,
            "--data" => data = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    let (true, Some(data)) = (serve, data) else {
        eprintln!("usage: holo-torrentio-service serve --data <dir>");
        std::process::exit(2);
    };
    let (service, line) = match holo_torrentio_service::Service::start(data) {
        Ok(x) => x,
        Err(e) => {
            println!("{}", serde_json::json!({ "error": format!("The add-on could not start: {e:#}") }));
            std::process::exit(1);
        }
    };
    println!("{}", serde_json::to_string(&line).unwrap_or_default());
    // The app died when its end of our input closes.
    let token = service.stop_signal();
    std::thread::spawn(move || {
        let mut sink = [0u8; 256];
        let mut stdin = std::io::stdin();
        while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
        token.cancel();
    });
    service.wait_for_stop();
    service.stop();
}
