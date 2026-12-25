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
    let (project, mut out) = all_targets(body);
    out.retain(|t| project.declares(t));
    out
}

/// The same with whatever is not a method of these classes.
fn all_targets(body: &str) -> (Project, Vec<String>) {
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
        .collect();
    out.sort();
    out.dedup();
    (project, out)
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
    let shape =
        |body: &str| Project::shape(format!("<?php class A {{ function f() {body} }}").as_bytes());
    assert_eq!(shape("{ return 1; }"), shape("{ return 2; }"));
    assert_ne!(shape("{ return 1; }"), shape(": B { return 1; }"));
}

/// Classes with a `run` each, for calls that can reach more than one.
const RUNS: &str = "<?php namespace App;
class A { function run(){} } class B { function run(){} }
class Base { function run(){} function go(){ $this->run(); } } class Child extends Base { function run(){} }
trait TA { function run(){} } trait TB { function run(){} }
class X { use TA, TB { TB::run insteadof TA; TA::run as other; } }
class Mine implements \\Psr\\Log\\LoggerInterface { function info($m){} }
function fill(&$x) { $x = new B; }";

/// The targets of the last call of `name` in `C::go($c, $u, …)`, and whether they are all.
fn reached(name: &str, body: &str) -> (Vec<String>, bool) {
    let src = format!(
        "<?php namespace App;\nclass C {{ function go($c, $u, $xs, a $a, Base $base, X $x2, \\Psr\\Log\\LoggerInterface $log) {{ {body} }}\n\
         function maybe(): ?B {{}} function mixed($u) {{ if ($u) {{ return new A; }} return $u; }} }}"
    );
    let project = Project::read(&[RUNS, &src].map(|s| s.as_bytes().to_vec()));
    let calls = project.calls(
        src.as_bytes(),
        "app/C.php",
        &QueryExtractor::new(Language::Php),
        &LaravelMaps::default(),
    );
    let call = calls
        .into_iter()
        .rfind(|c| c.name.as_deref() == Some(name) && c.src == "App\\C::go")
        .unwrap();
    let mut targets: Vec<String> = call
        .targets
        .iter()
        .map(|t| t.trim_start_matches("App\\").to_string())
        .collect();
    targets.sort();
    (targets, call.complete)
}

#[test]
fn a_call_reaches_every_type_its_receiver_can_have() {
    let both = ["A::run", "B::run"].as_slice();
    for (body, targets, complete) in [
        (
            "if($c){ $x=new A; } else { $x=new B; } $x->run();",
            both,
            true,
        ),
        ("$x=new A; if($c){ $x=new B; } $x->run();", both, true),
        (
            "$x=new A; switch($c){ case 1: $x=new B; break; case 2: break; } $x->run();",
            both,
            true,
        ),
        (
            "$x=new A; try { $x=new B; f(); } catch (\\Exception $e) {} $x->run();",
            both,
            true,
        ),
        (
            "$x=new A; foreach($xs as $i){ $x->run(); $x=new B; }",
            both,
            true,
        ),
        (
            "$x=new A; while($c){ if($u){ $x=new B; break; } $c--; } $x->run();",
            both,
            true,
        ),
        ("$x=$this->maybe(); $x ??= new A; $x->run();", both, true),
        ("$x=null; if($c){ $x=new A; } $x->run();", &["A::run"], true),
        ("$x=$u; if(!$x){ $x=new B; } $x->run();", &["B::run"], false),
        ("$x=$c ? new A : $u; $x->run();", &["A::run"], false),
        ("$x=new A; fill($x); $x->run();", &["A::run"], false),
        (
            "$x=new A; $f=function() use (&$x){ $x=new B; }; $x->run();",
            &["A::run"],
            false,
        ),
        ("$this->mixed(1)->run();", &["A::run"], false),
        ("$x=new A; foreach($xs as [$x]){ $x->run(); }", &[], false),
        (
            "if($u instanceof A){ return 1; } else { $u->run(); }",
            &[],
            false,
        ),
        ("if($u instanceof A){ return 1; } $u->run();", &[], false),
        (
            "if(!$u instanceof A){ return 1; } $u->run();",
            &["A::run"],
            true,
        ),
        (
            "if($u instanceof A || $u instanceof B){ $u->run(); }",
            both,
            true,
        ),
        ("$c && $u instanceof A && $u->run();", &["A::run"], true),
        ("$base->run();", &["Base::run", "Child::run"], true),
        ("(new Base)->run();", &["Base::run"], true),
        ("$a->run();", &["A::run"], true),
        ("$x2->run();", &["TB::run"], true),
    ] {
        let expected = targets.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert_eq!(reached("run", body), (expected, complete), "{body}");
    }
    assert_eq!(reached("other", "$x2->other();").0, ["TA::run"]);
    assert_eq!(
        reached("info", "$log->info(1);").0,
        ["Mine::info", "Psr\\Log\\LoggerInterface::info"]
    );
}

#[test]
fn names_follow_the_namespace_they_are_in() {
    let src = "<?php namespace N1 { class X { function run(){} } function helper(){} }
        namespace N2 { use function N1\\helper; class X { function run(){} }
        class C { function go(X $x){ $x->run(); helper(); \\N1\\helper(); strlen(1); } } }";
    let project = Project::read(&[src.as_bytes().to_vec()]);
    let calls = project.calls(
        src.as_bytes(),
        "a.php",
        &QueryExtractor::new(Language::Php),
        &LaravelMaps::default(),
    );
    let targets: Vec<_> = calls.iter().flat_map(|c| &c.targets).collect();
    assert_eq!(
        targets,
        ["N2\\X::run", "N1\\helper", "N1\\helper", "\\strlen"]
    );
}

#[test]
fn hostile_declarations_do_not_overflow_the_stack() {
    let brackets = format!(
        "<?php class A {{ /** @return A{} */ function f(){{}} }}",
        "[]".repeat(20_000)
    );
    let nested = format!(
        "<?php class A {{ /** @return {}A */ function f(){{}} }}",
        "array<".repeat(20_000)
    );
    let mut chain = String::from("<?php class K0 {}");
    for i in 1..20_000 {
        chain.push_str(&format!(" class K{i} extends K{} {{}}", i - 1));
    }
    chain.push_str(" class C { function go(K19999 $k){ $k->run(); } }");
    for src in [brackets, nested, chain] {
        let project = Project::read(&[src.as_bytes().to_vec()]);
        project.calls(
            src.as_bytes(),
            "a.php",
            &QueryExtractor::new(Language::Php),
            &LaravelMaps::default(),
        );
    }
}

/// Calls of `run` in `code`, which is in `namespace App` with `A::run` and `B::run`.
fn runs(code: &str) -> (Vec<String>, bool) {
    let src = format!(
        "<?php namespace App; class A {{ function run(){{}} }} class B {{ function run(){{}} }} {code}"
    );
    let project = Project::read(&[src.as_bytes().to_vec()]);
    let calls = project.calls(
        src.as_bytes(),
        "a.php",
        &QueryExtractor::new(Language::Php),
        &LaravelMaps::default(),
    );
    let runs: Vec<_> = calls
        .iter()
        .filter(|c| c.name.as_deref() == Some("run"))
        .collect();
    let mut targets: Vec<_> = runs.iter().flat_map(|c| c.targets.clone()).collect();
    targets.sort();
    targets.dedup();
    (targets, runs.iter().all(|c| c.complete))
}

#[test]
fn a_partly_known_receiver_is_never_complete() {
    for (code, targets) in [
        ("class C { /** @template T\n@param T $x */ function go($x){ $x->run(); } }", &[][..]),
        ("class C { /** @param A|mixed $x */ function go($x){ $x->run(); } }", &["App\\A::run"]),
        ("class C { function go(A|object $x){ $x->run(); } }", &["App\\A::run"]),
        ("class C { public $s; function __construct(){ $this->s=new A; } function go(){ $this->s->run(); } }
          class D { function k(C $c){ $c->s=new B; } }", &["App\\A::run"]),
        ("trait T { function b(){ $this->s=new B; } }
          class C { use T; private $s; function __construct(){ $this->s=new A; } function go(){ $this->s->run(); } }", &["App\\A::run"]),
        ("class C { protected $s; function __construct(A $s){ $this->s=$s; } function go(){ $this->s->run(); } }
          class D extends C { function __construct(){ $this->s=new B; } }", &["App\\A::run"]),
        ("class C { protected $s; function __construct(){ $this->s=new A; } function go(){ $this->s->run(); } } trait U { function b(){ $this->s=new B; } } class D extends C { use U; }", &["App\\A::run"]),
        ("class C { protected $s; function __construct(){ $this->s=new A; } function go(){ $this->s->run(); } } class D extends C { function __construct(protected $s){} }", &["App\\A::run"]),
        ("class C { protected $s; function __construct(){ $this->s=new A; } function go(){ $this->s->run(); } } class D extends C { function b(){ [$this->s,$n]=[new B,1]; } }", &["App\\A::run"]),
        ("trait T { function a(){ $this->s=new A; } function go(){ $this->s->run(); } }
          class C { use T; function b(){ $this->s=new B; } }", &["App\\A::run"]),
        ("class C { function go(){ $y=&$x; $x=new A; $y=new B; $x->run(); } }", &["App\\A::run"]),
    ] {
        let expected: Vec<_> = targets.iter().map(|t: &&str| t.to_string()).collect();
        assert_eq!(runs(code), (expected, false), "{code}");
    }
}

#[test]
fn every_type_that_reaches_the_call_is_followed() {
    let both = vec!["App\\A::run".to_string(), "App\\B::run".to_string()];
    for code in [
        "class C { private $xs; function __construct(){ $this->xs=[new A]; } function b(){ $this->xs[]=new B; }
          function go(){ foreach($this->xs as $x){ $x->run(); } } }",
        "class C { /** @param array<A|B> $xs */ function go($xs){ foreach($xs as $x){ $x->run(); } } }",
        "class C { function go($u){ foreach($u as $i){ foreach($i as $j){ if($j){ $x=new B; break 2; } } $x=new A; } $x->run(); } }",
        "class C { function go($u){ foreach($u as $i){ switch($i){ case 1: $x=new B; continue 2; } $x=new A; } $x->run(); } }",
    ] {
        assert_eq!(runs(code).0, both, "{code}");
    }
    let base = "class Base { function other(): self { return new Base; } function run(){} }
        class Child extends Base { function run(){} }
        class C { function go(Child $c){ $c->other()->run(); } }";
    assert_eq!(runs(base).0, ["App\\Base::run", "App\\Child::run"]);
}

#[test]
fn comments_in_a_grouped_import_are_not_names() {
    let src = "<?php namespace App; use App\\M\\{ Order, // an order
        /* the item */ Item, };
        class C { function go(Order $o, Item $i){ $o->run(); $i->run(); } }";
    let project = Project::read(&[src.as_bytes().to_vec()]);
    let calls = project.calls(
        src.as_bytes(),
        "a.php",
        &QueryExtractor::new(Language::Php),
        &LaravelMaps::default(),
    );
    let targets: Vec<_> = calls.iter().flat_map(|c| &c.targets).collect();
    assert_eq!(targets, ["App\\M\\Order::run", "App\\M\\Item::run"]);
}

#[test]
fn a_vague_type_does_not_hide_a_better_one() {
    for code in [
        "class C { function mk(): object { return new A; } function go(){ $this->mk()->run(); } }",
        "class C { /** @return mixed */ function mk(){ return new A; } function go(){ $this->mk()->run(); } }",
        "class C { /** @param mixed $j */ function go(A $j){ $j->run(); } }",
    ] {
        assert_eq!(runs(code).0, ["App\\A::run"], "{code}");
    }
}

#[test]
fn a_method_is_found_in_any_letter_case() {
    let src = "<?php namespace App; class A { function run(): B {} } class B { function go(){} }
        class C { function x(A $a){ $a->Run()->GO(); } }";
    let project = Project::read(&[src.as_bytes().to_vec()]);
    let calls = project.calls(
        src.as_bytes(),
        "a.php",
        &QueryExtractor::new(Language::Php),
        &LaravelMaps::default(),
    );
    let mut targets: Vec<_> = calls.iter().flat_map(|c| &c.targets).collect();
    targets.sort();
    assert_eq!(targets, ["App\\A::run", "App\\B::go"]);
    assert!(calls.iter().all(|c| c.complete));
}

#[test]
fn a_class_is_used_through_its_constants_and_its_name() {
    for body in [
        "Status::Paid;",
        "f(SendMail::class);",
        "new SendMail();",
        "SendMail::$queue;",
    ] {
        let class = if body.contains("Status") {
            "App\\Status"
        } else {
            "App\\SendMail"
        };
        assert!(
            all_targets(body).1.contains(&class.into()),
            "{body}: {:?}",
            all_targets(body).1
        );
    }
    // It has a constructor, which is what runs.
    assert_eq!(all_targets("new Pay($o);").1, ["App\\Pay::__construct"]);
    // Its own constants, and a class from elsewhere.
    assert!(
        all_targets("self::A; static::B; Page::C; \\Other\\Lib::D;")
            .1
            .is_empty()
    );
}

#[test]
fn a_relation_read_on_an_unknown_object_is_possible() {
    assert_eq!(all_targets("$unknown->customer->name;").1, ["customer"]);
    assert_eq!(all_targets("$unknown?->customer;").1, ["customer"]);
    assert!(all_targets("$unknown->total;").1.is_empty());
    // `Item` is known, and has no such relation.
    assert!(
        all_targets("(new Item)->customer;")
            .1
            .iter()
            .all(|t| t != "customer")
    );
}

#[test]
fn constants_in_a_signature_are_read() {
    let src = r#"<?php
namespace App\Http;
use App\Status;
class Page {
    public function by_default($s = Status::Paid) {}
    #[Shown(Status::Paid)]
    public function by_attribute() {}
    public function in_closure() { return fn ($s = Status::Paid) => 1; }
    public function in_static() { static $s = Status::Paid; }
    public function by_type(Status $s) {}
}
"#;
    let project = Project::read(&[APP, src].map(|s| s.as_bytes().to_vec()));
    let extractor = QueryExtractor::new(Language::Php);
    let calls = project.calls(
        src.as_bytes(),
        "app/Page.php",
        &extractor,
        &LaravelMaps::default(),
    );
    let mut readers: Vec<_> = calls
        .iter()
        .filter(|c| c.targets == ["App\\Status"])
        .map(|c| c.src.rsplit("::").next().unwrap())
        .collect();
    readers.sort_unstable();
    readers.dedup();
    assert_eq!(
        readers,
        ["by_attribute", "by_default", "in_closure", "in_static"]
    );
}
