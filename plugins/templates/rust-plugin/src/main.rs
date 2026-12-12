use kf_plugin_sdk::{Action, Context, Item, Plugin, Query};

struct MyPlugin;

impl Plugin for MyPlugin {
    fn init(&mut self, ctx: &Context) -> Result<Vec<String>, String> {
        ctx.log("my_plugin init");
        Ok(vec!["hello".to_string()])
    }

    fn query(&mut self, _ctx: &Context, _query: &Query) -> Result<Vec<Item>, String> {
        Ok(Vec::new())
    }

    fn action(&mut self, ctx: &Context, action: &Action) -> Result<(), String> {
        ctx.log(&format!("action: {}", action.id));
        Ok(())
    }
}

fn main() {
    if let Err(error) = kf_plugin_sdk::run(MyPlugin) {
        eprintln!("my_plugin: {error}");
        std::process::exit(1);
    }
}
