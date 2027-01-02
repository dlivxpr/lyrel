pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    assert!(
        args.iter().any(|a| a == "usage"),
        "missing usage subcommand: {:?}",
        args
    );
    assert!(
        args.windows(2).any(|w| w == ["--output-format", "json"]),
        "missing --output-format json: {:?}",
        args
    );
    println!(
        r#"{{"command":{{"data":{{"groups":[{{"name":"Gemini","buckets":[{{"id":"wk","name":"Weekly","window":"weekly","remaining_fraction":0.7,"reset_time":0}},{{"id":"5h","name":"5-Hour","window":"5h","remaining_fraction":0.4,"reset_time":1800000000}}]}}]}}}}}}"#
    );
}
