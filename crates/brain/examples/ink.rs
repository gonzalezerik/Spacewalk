//! Prints the strokes for a model's answer as JSON: ink ANSWER.txt [fixed brush]
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let answer = std::fs::read_to_string(args.next().expect("a file with the answer"))?;
    let brush = args.next().map(|b| b.parse().expect("a brush width"));
    let strokes: Vec<_> = brain::clients::draw::finished(&answer)?
        .iter()
        .flat_map(|s| s.strokes(brush))
        .map(|s| (s.color, s.width, s.points))
        .collect();
    println!("{}", serde_json::to_string(&strokes)?);
    Ok(())
}
