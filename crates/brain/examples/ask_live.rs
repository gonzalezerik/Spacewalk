//! Prints the plan for goals on one picture. Usage: ask_live LIVE_ENDPOINT PICTURE GOAL...
use brain::{
    Planner, PlannerConfig,
    clients::live::{Live, LiveGrounder, LivePlanner},
    planner::{build_request, parse_plan},
    services::{Grounder, Point, ServiceConfig},
};
use std::sync::Arc;
fn load(path: &str) -> protocol::Frame {
    let mut decoder =
        png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    decoder.set_transformations(png::Transformations::STRIP_16 | png::Transformations::EXPAND);
    let mut reader = decoder.read_info().unwrap();
    let mut data = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut data).unwrap();
    let channels = info.color_type.samples();
    protocol::Frame {
        rgb: data[..info.buffer_size()]
            .chunks(channels)
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        width: info.width,
        height: info.height,
        timestamp: 0,
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg = ServiceConfig::at(&args[1]);
    cfg.enabled = true;
    cfg.timeout_ms = 60_000;
    let live = Live::new(cfg)?;
    let mut grounder = LiveGrounder(live.clone());
    let mut planner = LivePlanner::new(live.clone());
    let frame = Arc::new(load(&args[2]));
    let history = std::env::var("HISTORY").unwrap_or_default();
    for goal in &args[3..] {
        planner.look(frame.clone());
        let request = build_request(&PlannerConfig::default(), goal, &history, "", None);
        let mut plan = parse_plan(&planner.complete(&request).await?)?;
        let (w, h) = (f64::from(frame.width), f64::from(frame.height));
        for action in &mut plan.actions {
            let Some((target, [x, y])) = action.marked() else {
                continue;
            };
            let near = Point {
                x: x / 1000. * w,
                y: y / 1000. * h,
            };
            let point = grounder.ground_near(target, near, &frame).await?;
            action.move_mark([point.x / w * 1000., point.y / h * 1000.]);
        }
        println!("## {goal}\n{}", serde_json::to_string(&plan)?);
    }
    Ok(())
}
