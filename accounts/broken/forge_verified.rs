// Must NOT compile: `Verified` (the evidence a session needs) has private fields, so code outside
// cascabel_accounts cannot make one for an unverified account; only `Account::sign_in` makes it.
// expect: has no visible field `user`
// deps: core std cascabel_crypto cascabel_accounts
use cascabel_accounts::Verified;

fn main() {
    let forged = Verified { user: 1, epoch: 0, confirmed: true };
    let _ = forged.user();
}
