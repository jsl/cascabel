//! tls_client CA HOST PORT SERVER_NAME PATH: a `cascabel_tls` client. It connects with
//! certificate verification on, sends `GET PATH`, reads the whole answer and prints
//! `version 0x0304 status 200 bytes N`, or `error CODE text` and exits 1.

use std::io::{Read, Write};

fn fail(code: u32, text: &str) -> ! {
    println!("error {} {}", code, text);
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 6 {
        eprintln!("usage: tls_client CA HOST PORT SERVER_NAME PATH");
        std::process::exit(2);
    }
    let config = match cascabel_tls::ClientConfig::from_roots_file(&args[1]) {
        Ok(config) => config,
        Err(error) => fail(error.code, &error.text),
    };
    let address = format!("{}:{}", args[2], args[3]);
    let tcp = match std::net::TcpStream::connect(address.as_str()) {
        Ok(tcp) => tcp,
        Err(error) => fail(40, &error.to_string()),
    };
    let mut stream = match cascabel_tls::connect(tcp, &config, &args[4], &cascabel_tls::Limits::standard()) {
        Ok(stream) => stream,
        Err(error) => fail(error.code, &error.text),
    };
    let request = format!("GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", args[5], args[4]);
    if let Err(error) = stream.write_all(request.as_bytes()) {
        fail(40, &error.to_string());
    }
    let _ = stream.flush();
    let mut answer = Vec::new();
    let mut chunk = vec![0u8; 65536];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => answer.extend_from_slice(&chunk[..n]),
            Err(error) => {
                // The server closes after one answer; some servers skip close_notify.
                if answer.is_empty() {
                    fail(40, &error.to_string());
                }
                break;
            }
        }
    }
    let version = stream.protocol_version();
    let _ = stream.close();
    let head_end = match answer.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(at) => at,
        None => fail(40, "no HTTP head in the answer"),
    };
    let status_line = String::from_utf8_lossy(&answer[..head_end]).to_string();
    let status = match status_line.split(' ').nth(1) {
        Some(code) => code.to_string(),
        None => "?".to_string(),
    };
    println!("version {:#06x} status {} bytes {}", version, status, answer.len() - head_end - 4);
}
