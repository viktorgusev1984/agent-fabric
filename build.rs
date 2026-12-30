use std::path::Path;

fn main() {
    // Keep CLI and MCP builds independent of Node. Embed a complete UI when available.
    println!("cargo::rustc-check-cfg=cfg(web_assets)");
    println!("cargo::rerun-if-changed=dist");
    if [
        "dist/app.js",
        "dist/agents.js",
        "dist/graph.js",
        "dist/factories.js",
        "dist/timeline.js",
        "dist/metrics.js",
        "dist/analytics.js",
        "dist/opportunities.js",
        "dist/repeats.js",
        "dist/specialization.js",
        "dist/planning.js",
        "dist/controls.js",
        "dist/regression.js",
        "dist/shadow.js",
        "dist/payback.js",
    ]
    .iter()
    .all(|p| Path::new(p).is_file())
    {
        println!("cargo::rustc-cfg=web_assets");
    }
}
