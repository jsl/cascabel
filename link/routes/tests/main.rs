use cascabel::{codec, root, Channel, Cx, Error, ProcError, Procedure, Response, Router, SecureBuilder};
use cascabel_link::Links;
use cascabel_routes::overlaps;

fn read(_: &Cx, _: &()) -> Result<Response, Error> { Ok(Response::new(200)) }
fn write(_: &Cx, _: &mut ()) -> Result<Response, Error> { Ok(Response::new(201)) }
fn ping(_: &Cx, _: &(), _: ()) -> Result<(), ProcError> { Ok(()) }
fn allow(_: &Cx, _: &()) -> Result<(), ProcError> { Ok(()) }

fn issues(builder: SecureBuilder<()>, links: Links) -> Vec<String> {
    match links.link(builder) {
        Ok(_) => panic!("expected link failure"),
        Err(errors) => errors,
    }
}

// Enumerate short literal/parameter/tail patterns. For this alphabet every
// intersection has a witness at the longer pattern's minimum length.
fn compare_router() {
    use cascabel::pure::{Segment, match_path};
    let mut patterns: Vec<Vec<u32>> = vec![Vec::new()];
    for depth in 0..3 {
        let n = patterns.len();
        for i in 0..n {
            if patterns[i].len() != depth || patterns[i].last() == Some(&1) { continue; }
            for part in 0..4 {
                let mut next = patterns[i].clone();
                next.push(part);
                patterns.push(next);
            }
        }
    }
    let mut paths = vec!["/".to_string()];
    for first in ["a", "b"] {
        paths.push(format!("/{}", first));
        for second in ["a", "b"] {
            paths.push(format!("/{}/{}", first, second));
            for third in ["a", "b"] {
                paths.push(format!("/{}/{}/{}", first, second, third));
            }
        }
    }
    let mut matches = Vec::new();
    for row in &patterns {
        let segments: Vec<Segment> = row.iter().map(|part| match *part {
            0 => Segment::Param, 1 => Segment::CatchAll,
            2 => Segment::Literal(vec![97]), _ => Segment::Literal(vec![98]),
        }).collect();
        let hits: Vec<bool> = paths.iter().map(|p| match_path(&segments, p.as_bytes()).is_some()).collect();
        matches.push(hits);
    }
    for (i, a) in patterns.iter().enumerate() {
        for (j, b) in patterns.iter().enumerate() {
            let witness = (0..paths.len()).any(|k| matches[i][k] && matches[j][k]);
            assert!(overlaps(a, b) == witness);
        }
    }
    println!("{} route pairs agree with match_path", patterns.len() * patterns.len());
}

fn main() {
    compare_router();
    let card = root().lit("cards").param::<u64>("id");
    let save = root().lit("save");
    let proc = Procedure::read("ping", codec::unit(), codec::unit());
    let chan = Channel::new("updates", codec::unit());
    let builder = Router::public().public_get(&card, read).public_post(&save, write)
        .public_procedure(&proc, ping).public_channel(&chan, allow);
    let linked = Links::new().page("listing", &card, "public").form("editor", &save, "public")
        .procedure("poll", proc.sig(), "public").channel("live", chan.sig(), "public")
        .link(builder).unwrap();
    assert!(linked.router().procedures().len() == 1);
    let errors = issues(Router::public().public_get(&card, read), Links::new()
        .page("missing", &save, "public").form("submit", &card, "public").page("menu", &card, "card.view"));
    assert!(errors.len() == 3 && errors[0].contains("missing destination")
        && errors[1].contains("wrong method") && errors[2].contains("wrong policy"));
    for path in ["/cards/new", "/cards/{other}", "/cards/{*tail}"] {
        assert!(issues(Router::public().public_get(&card, read).public_get(path, read),
                       Links::new())[0].contains("overlaps"));
    }
    assert!(!overlaps(&[], &[1]));
    assert!(!overlaps(&[2, 0], &[3, 1]));
    assert!(overlaps(&[2, 1], &[2, 3, 0]));
    assert!(Links::new().link(Router::public().public_get("/cards", read)
        .public_get("/cards/{*tail}", read).public_post("/cards", write)).is_ok());
    let stale = Procedure::read("ping", codec::unit(), codec::int("n", 1, 5));
    let wrong = Channel::new("updates", codec::int("x", 1, 8));
    let errors = issues(Router::public().public_procedure(&proc, ping).public_channel(&chan, allow),
        Links::new().procedure("old", stale.sig(), "public").channel("old", wrong.sig(), "public"));
    assert!(errors.len() == 2 && errors[0].contains("signature mismatch") && errors[1].contains("signature mismatch"));
    assert!(issues(Router::public().public_channel(&chan, allow).public_get("/{*all}", read),
                   Links::new())[0].contains("implicit"));
    println!("route linking passed");
}
