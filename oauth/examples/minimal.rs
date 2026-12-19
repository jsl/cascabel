use cascabel_crypto::{random, XKey};
use cascabel_fetch::{Endpoint, Method, OutboundDecl};
use cascabel_fetch_shell::Client;
use cascabel_oauth_shell::{describe_markdown, OAuth, OAuthDecl, OAuthError, Owner, Provider, ProviderUrl};

fn run() -> Result<(), OAuthError> {
    // 1. Declare: the token endpoint is a fetch endpoint (https, POST, small responses);
    //    the provider names its authorize URL, that endpoint, and the app's callback URL.
    let mut outbound = OutboundDecl::new();
    let token = outbound
        .add(Endpoint::https(b"idp_token", b"idp.example", b"/oauth/token").ok().unwrap()
            .allow(Method::Post).max_response(16384).ok().unwrap())
        .ok().unwrap();
    let mut providers = OAuthDecl::new();
    let idp = providers.add(
        Provider::new(
            b"idp",
            ProviderUrl::https(b"idp.example", b"/oauth/authorize")?,
            token,
            ProviderUrl::https(b"app.example", b"/oauth/idp/callback")?,
        )?
        .scope(b"profile")?
        .openid(b"https://idp.example")?,   // adds `openid`, a nonce, and ID token checks
        &outbound,
    )?;

    // 2. Review: one row per provider (client id and secret come from settings by default).
    print!("{}", describe_markdown(&providers, &outbound));

    // 3. Load at start-up: every missing or malformed setting is listed by name.
    //    In an app: OAuth::load_env(providers, client, key), with the key from
    //    random::load_xkey(&KeyDecl::encrypt_at_rest("oauth tokens", "OAUTH_TOKEN_KEY")).
    let key = XKey::new(random::random_key().map_err(|_| OAuthError::RandomUnavailable)?);
    let settings = |name: &str| match name {
        "OAUTH_IDP_CLIENT_ID" => Some(String::from("app-client-id")),
        "OAUTH_IDP_CLIENT_SECRET" => Some(String::from("from-the-environment")),
        _ => None,
    };
    let oauth = match OAuth::load(providers, Client::new(outbound), key, &settings) {
        Ok(o) => o,
        Err(issues) => {
            for i in issues { eprintln!("{}: {}", i.setting, i.code); }
            return Err(OAuthError::MissingSetting);
        }
    };

    // 4. The "connect" handler: 303 to the provider, with the flow cookie.
    let now = cascabel_oauth_shell::unix_now();
    let cookie_header: Option<&[u8]> = None;            // the request's Cookie header
    let owner = Owner::session(b"session nonce");       // or Owner::anonymous() to sign in
    let begin = oauth.begin(idp, cookie_header, &owner, now)?;
    println!("303 Location: {}", String::from_utf8_lossy(begin.location().as_bytes()));
    println!("Set-Cookie: {}", String::from_utf8_lossy(begin.set_cookie().as_bytes()));

    // 5. The callback handler (at the declared redirect URI): the query string, the Cookie
    //    header, the same owner. On success store `connected.tokens.as_text()` (sealed).
    let query = b"code=abc&state=dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    match oauth.finish(idp, query, Some(b"__Host-oauth=x"), &owner, now) {
        Ok(connected) => println!("connected; store {} bytes", connected.tokens.as_text().len()),
        Err(e) => println!("answer {} ({})", e.status(), e.code()),   // here: 400, state never issued
    }

    // 6. Calling the provider's API later: oauth.fresh(idp, &sealed, now)? refreshes when the
    //    token is within 60 s of expiry; oauth.authorize(idp, &sealed, builder, now)? adds
    //    the Bearer header to a fetch request. The app never holds the token itself.
    Ok(())
}

fn main() {
    match run() {
        Ok(()) => println!("example: ok"),
        Err(e) => {
            eprintln!("{}", e.code());
            std::process::exit(1);
        }
    }
}
