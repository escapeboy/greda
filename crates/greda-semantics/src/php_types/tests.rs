use super::*;

/// Declarations the tests share.
const APP: &str = r#"<?php
namespace App;

use App\Contracts\{Gateway, Logger as Log};
use Illuminate\Database\Eloquent\Model;
use Illuminate\Database\Eloquent\Relations\HasMany;
use Illuminate\Database\Eloquent\Relations\BelongsTo;

enum Status: string {
    case Paid = 'paid';
    public function label(): string { return ''; }
}

trait Audits { public function audit(): void {} }

class Customer extends Model { public function rename(): void {} }

class Order extends Model {
    protected function casts(): array { return ['status' => Status::class]; }
    public function customer(): BelongsTo { return $this->belongsTo(Customer::class); }
    /** @return HasMany<Item, $this> */
    public function items(): HasMany { return $this->hasMany(Item::class); }
    public function scopeOpen($query) { return $query; }
    public function total(): int { return 1; }
}

class Item extends Model {
    public function order(): BelongsTo { return $this->belongsTo(Order::class); }
    public function price(): int { return 1; } }

abstract class Base {
    public function shared(): static { return $this; }
    abstract public function run(): void;
}

class Pay extends Base implements Gateway {
    use Audits;
    public function __construct(private Order $order) {}
    public function run(): void {}
    public function charge(): Order { return $this->order; }
}

class SendMail { public function handle(): void {} }
"#;

const CONTRACTS: &str = r#"<?php
namespace App\Contracts;
interface Gateway { public function charge(); }
interface Logger { public function write(): void; }
"#;

/// `source → target` for each call `body` makes, in a method that has `$pay` (a `Pay`),
/// `$gateway` (a `Gateway`) and `$unknown`.
fn targets(body: &str) -> Vec<String> {
    let src = format!(
        "<?php\nnamespace App\\Http;\nuse App\\{{Pay, Order, Status, SendMail, Item}};\nuse App\\Contracts\\Gateway;\n\
         class Page {{\n  private Pay $pay;\n  public function show(Pay $pay, Gateway $gateway, $unknown) {{\n{body}\n  }}\n\
         private function pair() {{ return [new Pay(), new Order()]; }}\n}}\n"
    );
    let files = [APP, CONTRACTS, &src].map(|s| s.as_bytes().to_vec());
    let project = Project::read(&files);
    let mut out: Vec<String> = project
        .calls(
            src.as_bytes(),
            "app/Page.php",
            &QueryExtractor::new(Language::Php),
            &LaravelMaps::default(),
        )
        .into_iter()
        .filter(|c| c.src == "App\\Http\\Page::show")
        .flat_map(|c| c.targets)
        .filter(|t| project.declares(t))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn receivers_are_read_from_declarations() {
    for (body, expected) in [
        ("$pay->run();", vec!["App\\Pay::run"]),
        ("$this->pay->run();", vec!["App\\Pay::run"]),
        ("app(Pay::class)->run();", vec!["App\\Pay::run"]),
        ("resolve(Pay::class)?->run();", vec!["App\\Pay::run"]),
        ("$x = $pay; $x->run();", vec!["App\\Pay::run"]),
        (
            "$pay->charge()->total();",
            vec!["App\\Order::total", "App\\Pay::charge"],
        ),
        (
            "$pay->shared()->run();",
            vec!["App\\Base::shared", "App\\Pay::run"],
        ),
        ("$pay->audit();", vec!["App\\Audits::audit"]),
        ("(new SendMail)->handle();", vec!["App\\SendMail::handle"]),
        ("$unknown->run();", vec![]),
        (
            "if ($unknown instanceof Pay) { $unknown->run(); }",
            vec!["App\\Pay::run"],
        ),
        (
            "[$a, $b] = $this->pair(); $b->total();",
            vec!["App\\Http\\Page::pair", "App\\Order::total"],
        ),
        ("fn () => $pay->run();", vec!["App\\Pay::run"]),
        ("Status::Paid->label();", vec!["App\\Status::label"]),
        ("SendMail::dispatch();", vec!["App\\SendMail::handle"]),
    ] {
        assert_eq!(targets(body), expected, "{body}");
    }
}

#[test]
fn eloquent_is_followed_through_queries_and_relations() {
    for (body, expected) in [
        ("Order::find(1)->total();", "App\\Order::total"),
        (
            "Order::query()->where('a', 1)->first()?->total();",
            "App\\Order::total",
        ),
        (
            "foreach (Order::all() as $o) { $o->total(); }",
            "App\\Order::total",
        ),
        (
            "Order::where('a', 1)->get()->each(fn ($o) => $o->total());",
            "App\\Order::total",
        ),
        ("Order::open()->get();", "App\\Order::scopeOpen"),
        (
            "$pay->charge()->customer->rename();",
            "App\\Customer::rename",
        ),
        (
            "$pay->charge()->items()->first()->price();",
            "App\\Item::price",
        ),
        ("$pay->charge()->status->label();", "App\\Status::label"),
        ("Order::with('customer')->get();", "App\\Order::customer"),
        (
            "Order::with(['items:id' => fn ($q) => $q])->get();",
            "App\\Order::items",
        ),
        (
            "Item::whereHas('order.customer')->get();",
            "App\\Order::customer",
        ),
        (
            "$pay->charge()->load('customer', 'items');",
            "App\\Order::items",
        ),
    ] {
        let found = targets(body);
        assert!(found.iter().any(|t| t == expected), "{body}: {found:?}");
    }
    // Reading a relation runs its method.
    assert!(targets("$pay->charge()->customer->name;").contains(&"App\\Order::customer".into()));
}

#[test]
fn an_anonymous_class_calls_its_own_methods() {
    let src = "<?php\nreturn new class {\n  function up() { $this->parts(); }\n  function parts() {}\n};\n";
    let project = Project::read(&[src.as_bytes().to_vec()]);
    let calls = project.calls(
        src.as_bytes(),
        "m/one.php",
        &QueryExtractor::new(Language::Php),
        &LaravelMaps::default(),
    );
    assert_eq!(calls[0].src, "m/one.php::up");
    assert_eq!(calls[0].targets, ["m/one.php::parts"]);
}

#[test]
fn an_interface_call_reaches_its_implementations() {
    assert_eq!(
        targets("$gateway->charge();"),
        ["App\\Contracts\\Gateway::charge", "App\\Pay::charge"]
    );
}

#[test]
fn a_variable_keeps_the_type_it_has_at_the_call() {
    assert_eq!(
        targets("$x = new Order; $x->total(); $x = $unknown; $x->run();"),
        ["App\\Order::total"]
    );
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    let n = 3000;
    for body in [
        format!("$x = {}1{};", "[".repeat(n), "]".repeat(n)),
        format!("$x = $unknown{};", "->a()".repeat(n)),
        format!("$x = {}1{};", "f(fn () => ".repeat(n), ")".repeat(n)),
        format!("$x = {}1;", "$unknown ?? ".repeat(n)),
    ] {
        assert!(targets(&body).is_empty());
    }
}

#[test]
fn a_shape_changes_with_declarations_only() {
    let shape = |body: &str| {
        Project::shape(format!("<?php class A {{ function f() {body} }}").as_bytes()).hash
    };
    assert_eq!(shape("{ return 1; }"), shape("{ return 2; }"));
    assert_ne!(shape("{ return 1; }"), shape(": B { return 1; }"));
}
