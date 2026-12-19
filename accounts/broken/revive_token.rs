// Must NOT compile: a token's state is private, so a used token cannot be turned back into an
// issued one; the only ways to change a token are `superseded` and `Account::redeem`, which are
// proved never to leave `Used`.
// expect: has no visible field `state`
// deps: core std cascabel_crypto cascabel_accounts
use cascabel_accounts::{Token, TokenState};

fn revive(mut t: Token) -> Token {
    t.state = TokenState::Issued;
    t
}

fn main() {
    let _ = revive;
}
