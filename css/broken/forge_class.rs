// Must NOT compile: `Class` has private fields and only `Linked::class` makes one, so a class
// handle cannot be forged for a name the checked file does not hold.
// expect: has no visible field `emitted`
// deps: core std cascabel_crypto cascabel_assets cascabel_css
use cascabel_css::Class;

struct App;

fn main() {
    let _c: Class<App> = Class { emitted: b"app_ghost".to_vec(), marker: core::marker::PhantomData };
}
