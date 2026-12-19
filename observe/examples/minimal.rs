use cascabel_observe_shell::*;

// Labels are a closed enum: the only series `cards_moved_total` can ever have.
#[derive(Clone, Copy)]
enum Column { Todo, Done }
impl Label for Column {
    fn key() -> &'static str { "column" }
    fn count() -> usize { 2 }
    fn index(self) -> usize { self as usize }
    fn name(i: usize) -> &'static str { ["todo", "done"][i] }
}
fn database_up() -> bool { true }

fn main() {
    if let Err(e) = run() {
        eprintln!("observability declaration refused: {}", e.code());
        std::process::exit(1);
    }
}

fn run() -> Result<(), ObserveError> {
    // 1. The declaration: what a reviewer reads (describe_markdown below).
    let mut obs = Observe::new(1024);
    let moved = obs.event("card_moved", Level::Info, &[
        uint("card"), code("to"),
        personal("email", Redaction::Fingerprint), secret("token", Redaction::Omit),
    ])?;
    let failed = obs.error("board.save_failed", "save_failed", &[personal("owner", Redaction::Prefix(2))])?;
    let moves = obs.counter::<Column>("cards_moved_total", "Cards moved, by column")?;
    let health = obs.health(&[(Check { name: "database", critical: true }, database_up)])?;

    // 2. Log: a declared event and typed values, in the order of its fields. A real app uses
    //    obs.logger(Box::new(StdoutSink), config.take_secret(LOG_KEY)); this one is fixed for the check.
    let (log, sink) = Logger::for_tests(1024, || 1734567890123, true);
    let req = log.request_with(RequestId::parse(b"req-0001-abcd").unwrap());
    req.emit(&moved, &[Arg::Uint(42), Arg::Code("done"), Arg::personal(b"ana@example.com"), Arg::secret(b"tok_51Hx")])?;
    req.report(&failed, &[Arg::personal(b"Ana Lucia")])?;
    println!("refused: {}", req.emit(&moved, &[Arg::Uint(42)]).err().unwrap().code());
    print!("{}", sink.text());

    // 3. Metrics, health, and the declaration as a table.
    moves.lock().unwrap().inc(Column::Done);
    print!("{}", String::from_utf8_lossy(&obs.exposition(None).body));
    let h = health.respond();
    println!("health {} {}", h.status, String::from_utf8_lossy(&h.body));
    print!("{}", obs.describe_markdown());
    Ok(())
}
