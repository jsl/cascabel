use cascabel::{root, Cx, Method, Request, Response, Router};
use cascabel_endpoints::Endpoints;

fn main() {
    let (_, preview) = Endpoints::new(Router::<()>::public())
        .inspect("preview", root(), |_, _| Ok(Response::new(200))).unwrap();
    let cx = Cx::new(Request::new(Method::Get, "/"), vec![]);
    let _ = preview.form(&cx, (), vec![]);
}
