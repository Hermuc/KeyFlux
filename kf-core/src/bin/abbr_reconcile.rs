use kf_core::abbrreconcile;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: abbr-reconcile <config.json> <plan.json>");
        std::process::exit(2);
    }
    let cfg = std::fs::read_to_string(&args[1]).expect("读 config");
    let plan = std::fs::read_to_string(&args[2]).expect("读 plan");
    let r = abbrreconcile::reconcile(&cfg, &plan).expect("对账");
    println!("引擎侧: {} 条", r.engine.len());
    println!("声明侧: {} 条", r.declared.len());
    let only_declared = r.only_in_declared();
    let only_engine = r.only_in_engine();
    if !only_declared.is_empty() {
        println!("✗ 声明了但引擎没注册（用户按键会没反应）:");
        for c in &only_declared {
            println!("    {c}");
        }
    }
    if !only_engine.is_empty() {
        println!("✗ 引擎注册了但没声明（幽灵条目）:");
        for c in &only_engine {
            println!("    {c}");
        }
    }
    if r.is_consistent() {
        println!("✓ ABBR RECONCILE: PASS");
    } else {
        println!("✗ ABBR RECONCILE: FAIL");
        std::process::exit(1);
    }
}
