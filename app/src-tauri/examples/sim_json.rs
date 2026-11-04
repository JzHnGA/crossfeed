//! Dump a real simulation result as the JSON the UI receives.
//! `cargo run -p crossfeed-app --example sim_json -- '{"seed":1,"durationS":30,"targetDelayMs":150,"devices":[{"offsetMs":0},{"offsetMs":0},{"offsetMs":0}]}'`
fn main() {
    let arg = std::env::args().nth(1).expect("SimInput JSON argument");
    let input: crossfeed_app_lib::SimInput = serde_json::from_str(&arg).expect("valid SimInput JSON");
    println!("{}", serde_json::to_string(&crossfeed_app_lib::simulate(input)).unwrap());
}
