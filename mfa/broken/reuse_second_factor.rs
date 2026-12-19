// expect: moved
// deps: core std cascabel_accounts cascabel_mfa
//! A SecondFactor is linear: spent by the action it allows (here, disabling), it cannot also
//! re-enrol.
use cascabel_mfa::{Factor, Freshness, Moment, Totp, Secret};

fn main() {
    let secret = Secret::from_bytes(b"12345678901234567890").ok().unwrap();
    let f = Factor::new(1);
    let now = Moment::at(1_800_000_000).unwrap();
    let fresh = Freshness::new(300).ok().unwrap();
    let (f, ev) = f.verify(&Totp::standard(), &secret, now, b"123456").into_parts();
    let ev = ev.unwrap();
    let _ = f.disable(ev, now, fresh);
    let _ = f.begin(Some(ev), now, fresh);
}
