use std::env;
pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        println!("  Logged in to gitlab.com as bob");
        println!("  Logged in to git.corp.internal as bob");
        return;
    }
    if args.len() >= 2 && args[0] == "api" {
        let path = args
            .iter()
            .find(|a| a.starts_with("projects/"))
            .cloned()
            .unwrap_or_default();
        if path.contains("/notes") {
            println!(r#"[{{"id":1,"body":"Ship it!","author":{{"username":"bob"}}}}]"#);
            return;
        }
        if path.contains("/jobs/") {
            println!(
                r#"{{"id":555,"name":"security-scan","status":"failed","allow_failure":true,"web_url":"https://gitlab.com/org/app/-/jobs/555"}}"#
            );
            return;
        }
        if path.contains("/merge_requests/") && args.iter().any(|a| a == "PUT") {
            println!(r#"{{"merge_when_pipeline_succeeds":false}}"#);
            return;
        }
        if path.contains("forker%2Fapp") {
            println!(
                r#"{{"path_with_namespace":"forker/app","forked_from_project":{{"path_with_namespace":"upstream/app"}}}}"#
            );
            return;
        }
        println!(r#"{{"path_with_namespace":"upstream/app","forked_from_project":null}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "list" {
        let host = env::var("GITLAB_HOST").unwrap_or_else(|_| "gitlab.com".to_owned());
        println!(
            r#"[{{"iid":7,"title":"Refactor pipeline","web_url":"https://{host}/upstream/app/-/merge_requests/7","state":"opened","draft":false,"source_branch":"feat/gl","target_branch":"main","sha":"2222222222222222222222222222222222222222","detailed_merge_status":"mergeable","merge_when_pipeline_succeeds":true,"author":{{"username":"bob"}},"jobs":[{{"id":555,"name":"security-scan","status":"failed","allow_failure":true,"web_url":"https://{host}/jobs/555"}},{{"id":556,"name":"deploy-prod","status":"manual","allow_failure":false,"web_url":"https://{host}/jobs/556"}}]}}]"#
        );
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "view" {
        let num = args.get(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(7);
        println!(
            r#"{{"iid":{num},"source_branch":"feat/gl","sha":"2222222222222222222222222222222222222222"}}"#
        );
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "create" {
        println!(r#"{{"iid":8,"web_url":"https://gitlab.com/upstream/app/-/merge_requests/8"}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "mr" && args[1] == "merge" {
        let joined = args.join(" ");
        println!("mr merged: {joined}");
        return;
    }
    eprintln!("unexpected fake glab args: {:?}", args);
    std::process::exit(2);
}
