use std::env;
pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() >= 2 && args[0] == "login" && args[1] == "list" {
        let extra = env::var("FAKE_TEA_EXTRA_URL").unwrap_or_default();
        if !extra.is_empty() {
            println!(
                r#"[{{"name":"gitea","url":"https://gitea.com"}},{{"name":"forgejo","url":"https://next.forgejo.org"}},{{"name":"codeberg","url":"https://codeberg.org"}},{{"name":"local","url":"{extra}"}}]"#
            );
        } else {
            println!(
                r#"[{{"name":"gitea","url":"https://gitea.com"}},{{"name":"forgejo","url":"https://next.forgejo.org"}},{{"name":"codeberg","url":"https://codeberg.org"}}]"#
            );
        }
        return;
    }
    if args.len() >= 2 && args[0] == "api" {
        let endpoint = args
            .iter()
            .find(|a| a.starts_with('/'))
            .cloned()
            .unwrap_or_default();
        if endpoint.contains("/timeline") {
            println!(r#"[{{"id":10,"type":"comment","body":"Looks great"}}]"#);
            return;
        }
        if endpoint.contains("/statuses") {
            println!(
                r#"[{{"id":20,"context":"ci/build","status":"warning","description":"minor lint"}}]"#
            );
            return;
        }
        if endpoint.contains("/issues?type=pulls") {
            println!(
                r#"[{{"number":15,"title":"Fix tea bug","html_url":"https://codeberg.org/org/repo/pulls/15"}}]"#
            );
            return;
        }
        if endpoint.contains("/merge") {
            println!(r#"{{"ok":true}}"#);
            return;
        }
        if endpoint.contains("forker/") {
            println!(
                r#"{{"full_name":"forker/lib","fork":true,"parent":{{"full_name":"upstream/lib"}}}}"#
            );
            return;
        }
        println!(r#"{{"full_name":"upstream/lib","fork":false,"parent":null}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" && args[1] == "list" {
        println!(
            r#"[{{"number":15,"title":"Fix tea bug","html_url":"https://codeberg.org/upstream/lib/pulls/15","state":"open","draft":false,"merged":false,"head":{{"ref":"feat/tea","sha":"3333333333333333333333333333333333333333"}},"base":{{"ref":"main"}},"mergeable":true,"user":{{"login":"carol"}},"statuses":[{{"id":20,"context":"ci/build","status":"warning","description":"minor lint"}}]}}]"#
        );
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" && args[1] == "create" {
        println!(r#"{{"number":16,"html_url":"https://codeberg.org/upstream/lib/pulls/16"}}"#);
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" && args[1] == "merge" {
        println!("tea merged: {}", args.join(" "));
        return;
    }
    if args.len() >= 2 && args[0] == "pulls" {
        println!(
            r#"{{"number":15,"head":{{"ref":"feat/tea","sha":"3333333333333333333333333333333333333333"}}}}"#
        );
        return;
    }
    eprintln!("unexpected fake tea args: {:?}", args);
    std::process::exit(2);
}
