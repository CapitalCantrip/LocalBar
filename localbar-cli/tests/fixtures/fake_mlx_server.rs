use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port = args.windows(2).find(|w| w[0] == "--port").map(|w| w[1].clone()).expect("--port");
    let loading_ms = std::env::var("FAKE_SERVER_LOADING_MS").map_or(0, |ms| ms.parse().expect("milliseconds"));
    if let Some(launches) = std::env::var_os("FAKE_SERVER_LAUNCHES") {
        let mut launches = File::options().create(true).append(true).open(launches).expect("launches file");
        launches.write_all(format!("{}\n", std::process::id()).as_bytes()).expect("record the launch");
    }
    std::thread::sleep(std::time::Duration::from_millis(loading_ms));
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("bind");
    println!("fake mlx server listening on {port}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.read(&mut [0u8; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    }
}
