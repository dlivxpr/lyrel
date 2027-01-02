use std::env;
use std::fs;
pub fn run() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let mut unauth = env::var("FAKE_GH_UNAUTH").ok().as_deref() == Some("1");
    let mut pr_view_file = env::var("FAKE_GH_PR_VIEW_FILE").ok();
    let mut args = Vec::with_capacity(raw_args.len());
    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--lyrel-fake-mode" => i += 2,
            "--fake-gh-unauth" => {
                unauth = true;
                i += 1;
            }
            "--fake-gh-pr-view-file" => {
                pr_view_file = raw_args.get(i + 1).cloned();
                i += 2;
            }
            _ => {
                args.push(raw_args[i].clone());
                i += 1;
            }
        }
    }
    if unauth {
        if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
            eprintln!("You are not logged into any GitHub hosts. To log in, run: gh auth login");
            std::process::exit(1);
        }
        if args.len() >= 2 && args[0] == "pr" && args[1] == "view" {
            eprintln!("To get started with GitHub CLI, please run:  gh auth login");
            std::process::exit(4);
        }
        if args.first().map(String::as_str) == Some("api") {
            std::process::exit(1);
        }
        std::process::exit(2);
    }
    if args.len() >= 2 && args[0] == "auth" && args[1] == "status" {
        if let Ok(hosts) = env::var("FAKE_GH_AUTH_HOSTS") {
            for h in hosts.split(',').filter(|s| !s.trim().is_empty()) {
                println!("  Logged in to {} account alice (keyring)", h.trim());
            }
        } else {
            println!("  Logged in to github.com account alice (keyring)");
            println!("  Logged in to ghe.internal.example account alice (keyring)");
        }
        return;
    }
    if args.len() >= 2 && args[0] == "repo" && args[1] == "view" {
        let repo = args.get(2).cloned().unwrap_or_default();
        let is_fork = repo.starts_with("forker/");
        if is_fork {
            println!(
                r#"{{"nameWithOwner":"{repo}","isFork":true,"parent":{{"nameWithOwner":"upstream/core"}}}}"#
            );
        } else {
            println!(r#"{{"nameWithOwner":"{repo}","isFork":false,"parent":null}}"#);
        }
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "view" {
        let host = env::var("GH_HOST").unwrap_or_else(|_| "github.com".to_owned());
        if let Ok(body) = env::var("FAKE_GH_PR_VIEW_BODY") {
            print!("{body}");
            return;
        }
        if let Some(ref file_path) = pr_view_file
            && let Ok(body) = fs::read_to_string(file_path)
        {
            print!("{body}");
            return;
        }
        let num = args
            .get(2)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(42);
        let head_sha = env::var("FAKE_GH_HEAD_SHA")
            .unwrap_or_else(|_| "1111111111111111111111111111111111111111".to_owned());
        let state = env::var("FAKE_GH_PR_STATE").unwrap_or_else(|_| "OPEN".to_owned());
        let is_timeline = args.iter().any(|a| a.contains("comments,reviews"));
        if is_timeline {
            println!(
                r#"{{"number":{num},"title":"Add feature","state":"{state}","url":"https://{host}/upstream/core/pull/{num}","comments":[{{"body":"LGTM"}}],"reviews":[{{"state":"APPROVED"}}],"commits":[{{"oid":"{head_sha}"}}]}}"#
            );
            return;
        }
        println!(
            r#"{{"number":{num},"title":"Add feature","url":"https://{host}/upstream/core/pull/{num}","state":"{state}","isDraft":false,"headRefName":"feat/demo","headRefOid":"{head_sha}","baseRefName":"main","mergeable":"MERGEABLE","autoMergeRequest":{{"mergeMethod":"SQUASH"}},"author":{{"login":"alice"}},"statusCheckRollup":[{{"name":"manual-deploy","status":"waiting_for_approval","conclusion":"","databaseId":101,"detailsUrl":"https://{host}/checks/101"}},{{"name":"lint","status":"completed","conclusion":"action_required","databaseId":102,"detailsUrl":"https://{host}/checks/102"}},{{"name":"audit","status":"completed","conclusion":"warning","databaseId":103,"detailsUrl":"https://{host}/checks/103"}}]}}"#
        );
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "create" {
        println!("https://github.com/upstream/core/pull/99");
        return;
    }
    if args.len() >= 2 && args[0] == "pr" && args[1] == "merge" {
        let joined = args.join(" ");
        println!("merged: {joined}");
        return;
    }
    if args.len() >= 2 && args[0] == "api" {
        println!(
            r#"{{"id":101,"name":"manual-deploy","status":"waiting_for_approval","conclusion":"action_required","output":{{"title":"Needs review","summary":"Approve deploy"}}}}"#
        );
        return;
    }
    if args.len() >= 2 && args[0] == "search" && args[1] == "prs" {
        println!(
            r#"[{{"number":42,"title":"Add feature","url":"https://github.com/upstream/core/pull/42","state":"open","isDraft":false}}]"#
        );
        return;
    }
    eprintln!("unexpected fake gh args: {:?}", args);
    std::process::exit(2);
}
