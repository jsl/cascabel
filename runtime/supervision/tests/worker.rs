use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::io::{Read,Write};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let stop = Arc::new(AtomicBool::new(false));
    let result = unsafe { cascabel_worker::run(stop, || {
        if args[2] == "hang" { std::thread::sleep(Duration::from_secs(10)); }
        if args[2] == "fail" { return Err(std::io::Error::other("failed init")); }
        std::fs::read(&args[1])
    }, |listener, data, shutdown| {
        listener.set_nonblocking(true)?;
        let mut count = 0;
        while !shutdown.load(Ordering::SeqCst) || args[2] == "stuck" {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut byte = [0u8;1];
                    stream.read_exact(&mut byte)?;
                    if byte[0] == 1 { std::process::exit(17); }
                    count += 1;
                    stream.write_all(&data)?;
                    stream.write_all(&[count])?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }) };
    if result.is_err() { std::process::exit(1); }
}
