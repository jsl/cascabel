// The second USAGE.md example, built and run by check-with-rattle.sh: currencies as data.
// Each client bills in its own currency, held in a column and declared as a closed set; the
// billable amounts of several projects are summed per currency, and one sum re-enters the
// typed world as Money<EUR>.
use cascabel_money::{AnyMoney, Decimal, Money, Rounding, EUR, GBP, USD};
use cascabel_money_decl::{AnyMoneyField, CurrencySet, MoneyDecl, Totals};
use db_schema::Value;

fn text(m: AnyMoney) -> String {
    let code = String::from_utf8(m.currency().code().to_vec()).unwrap();
    format!("{} {}", String::from_utf8(m.format()).unwrap(), code)
}

fn main() {
    // 1. The declaration: the rate's currency is the client's `currency` column, one of three.
    let billed_in = CurrencySet::new().with::<USD>().with::<EUR>().with::<GBP>();
    let decl = MoneyDecl::new().any_field(AnyMoneyField::of("project.hourly_rate", "currency", billed_in));
    assert!(decl.check().is_empty());
    print!("{}", decl.describe());
    let rate_field = decl.find_any("project.hourly_rate").unwrap();

    // 2. Rows as the database returns them: (currency column, rate column in minor units, hours).
    let rows = [("USD", 15000, "12.5"), ("EUR", 9500, "40"), ("USD", 12000, "3.25"), ("GBP", 11000, "8")];
    let mut totals = Totals::new();
    for (code, minor, hours) in rows.iter() {
        let rate = rate_field.from_values(&Value::Text(code.to_string()), &Value::Int(*minor)).ok().unwrap();
        let billable = rate.times(Decimal::parse(hours.as_bytes()).ok().unwrap(), Rounding::HalfEven).ok().unwrap();
        totals.add(billable).ok().unwrap();
    }
    let sums: Vec<String> = totals.sums().iter().map(|m| text(*m)).collect();
    println!("billable {}", sums.join(", "));

    // 3. Mixing currencies is a value-level refusal, not a silent sum.
    let usd = totals.sums()[0];
    let eur = totals.sums()[1];
    println!("USD + EUR -> {}", usd.add(eur).err().unwrap().code());

    // 4. Back to the typed world: exact, or refused if the currency is not EUR.
    let typed: Money<EUR> = Money::from_any(eur).ok().unwrap();
    println!("typed {} EUR", String::from_utf8(typed.format()).unwrap());
    println!("as EUR from USD -> {}", Money::<EUR>::from_any(usd).err().unwrap().code());

    // 5. Forms and JSON check the currency against the declared set.
    let chf = rate_field.parse_input("CHF", "100").err().unwrap();
    println!("CHF -> {}", chf.code());
    let inexact = rate_field.parse_input("USD", "100.001").err().unwrap();
    println!("USD 100.001 -> {}", inexact.code());
    let json = rate_field.to_json(eur).ok().unwrap();
    println!("json {}", String::from_utf8(cascabel_json::encode(&json)).unwrap());
}
