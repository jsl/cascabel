// The USAGE.md example, built and run by check-with-rattle.sh (which also checks that
// USAGE.md quotes this file exactly). An invoice line in dollars with 21% VAT, split three
// ways, converted to euros, stored and read back.
use cascabel_money::{Decimal, Money, Percent, Rate, Rounding, TaxLine, EUR, USD};
use cascabel_money_decl::{MoneyDecl, MoneyField};

fn text<C: cascabel_money::Currency>(m: Money<C>) -> String {
    String::from_utf8(m.format()).unwrap()
}

fn main() {
    // 1. The declaration: what a reviewer reads.
    let vat = Percent::parse(b"21").ok().unwrap();
    let decl = MoneyDecl::new()
        .field(MoneyField::of::<USD>("invoice.net"))
        .field(MoneyField::of::<USD>("invoice.refund").allow_negative())
        .field(MoneyField::of::<EUR>("invoice.net_eur").rounding(Rounding::HalfUp))
        .tax("vat", vat, Rounding::HalfEven)
        .conversion::<USD, EUR>(Rounding::HalfUp);
    assert!(decl.check().is_empty());
    print!("{}", decl.describe());

    // 2. A form submits "19.99"; the field reads it exactly.
    let net_field = decl.find("invoice.net").unwrap();
    let net: Money<USD> = net_field.parse_input("19.99").ok().unwrap();

    // 3. Tax is rounded once, per line; gross = net + tax exactly.
    let tax = decl.find_tax("vat").unwrap();
    let line = TaxLine::compute(net, tax.rate(), tax.rounding()).ok().unwrap();
    println!("net {} tax {} gross {}", text(line.net()), text(line.tax()), text(line.gross()));

    // 4. Split the gross three ways: the parts always add up to the whole.
    let parts = line.gross().allocate(&[1, 1, 1]).ok().unwrap();
    let shown: Vec<String> = parts.iter().map(|p| text(*p)).collect();
    println!("split {}", shown.join(" + "));

    // 5. Conversion only through a Rate<USD, EUR>.
    let rate: Rate<USD, EUR> = Rate::parse(b"0.9214").ok().unwrap();
    let eur = line.gross().convert(rate, Rounding::HalfUp).ok().unwrap();
    println!("in EUR {}", text(eur));

    // 6. Storage: an integer column of minor units, read back exactly.
    let stored = net_field.to_value(net).ok().unwrap();
    let back: Money<USD> = net_field.from_value(&stored).ok().unwrap();
    assert!(back.equals(net));

    // 7. Refusals carry stable codes.
    let refused = net_field.parse_input::<USD>("19.999").err().unwrap();
    println!("19.999 -> {}", refused.code());
    let negative = net_field.parse_input::<USD>("-1.00").err().unwrap();
    println!("-1.00 -> {}", negative.code());
    let d = Decimal::parse(b"1e3").err().unwrap();
    println!("1e3 -> {}", d.code());
}
