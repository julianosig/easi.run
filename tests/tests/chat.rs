//! A session's chat, through the running application: the container it runs in, what its MCP socket reaches, and its
//! terminal. The program itself comes from its vendor's installer, whatever the network lets through: nothing here
//! needs it to have arrived.

mod common;

use std::time::Duration;

use common::{Admin, INSTANCE, TYPING, answer, call, docker, mcp};
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const PREFIX: &str = "e2e chat ";

async fn account(admin: &Admin, name: &str) -> String {
    account_of(admin, name, "codex").await
}

async fn account_of(admin: &Admin, name: &str, product: &str) -> String {
    let name = format!("{PREFIX}{name}");
    let listed = admin.get("/api/chat-accounts").await.expect("the accounts");
    for old in listed["accounts"].as_array().unwrap().iter().filter(|a| a["name"] == name.as_str()) {
        let path = format!("/api/chat-accounts/{}", old["id"].as_str().unwrap());
        admin.call(Method::DELETE, &path, None).await.expect("an earlier run's account goes");
    }
    let body = json!({"name": name, "product": product});
    let created = admin.call(Method::POST, "/api/chat-accounts", Some(body)).await.expect("an account");
    created["id"].as_str().unwrap().to_owned()
}

fn runner(session: &str) -> String {
    format!("{INSTANCE}-{session}-runner")
}

/// A place's folder and the keep of its conversations, which nothing but the uninstall removes: a test's own go with
/// the test.
fn folder(place: &str) -> String {
    format!("{INSTANCE}-folder-{place}")
}

fn kept(place: &str) -> String {
    format!("{INSTANCE}-chats-{place}")
}

fn forget_folder(place: &str) {
    for volume in [folder(place), kept(place)] {
        let (gone, said) = docker(&["volume", "rm", &volume]);
        assert!(gone, "{said}");
    }
}

/// What `script` prints in the chat's container, as its own user.
fn in_chat(session: &str, script: &str) -> String {
    let (ok, said) = docker(&["exec", "--user", "10007:10007", &runner(session), "bash", "-c", script]);
    assert!(ok, "{script}: {said}");
    said
}

/// `text` as one single-quoted shell word.
fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn inspected(container: &str) -> Value {
    let (ok, text) = docker(&["inspect", container]);
    assert!(ok, "{text}");
    serde_json::from_str::<Value>(&text).unwrap()[0].clone()
}

/// What the chat's own MCP socket answers `requests` with, as `user` in its container, by id.
/// Alone: each holds a session beside another's, and the sessions at once are counted (scripts/e2e.sh).
mod exclusive {
    use super::*;

    /// A session that had a chat open opens it again as it starts again after the admin was stopped (an update): with
    /// the same account, and in the place of its home it worked in, where its program finds its conversation.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_chat_opens_again_with_its_session_in_the_place_it_had() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let id = account(&admin, "again").await;
        let chat = format!("/api/sessions/{session}/chat");
        admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect("a chat");
        let place = format!("RUNNER_PLACE={session}");
        assert!(inspected(&runner(&session))["Config"]["Env"].to_string().contains(&place));

        let (restarted, said) = docker(&["restart", "--time", "120", common::ADMIN_CONTAINER]);
        assert!(restarted, "{said}");
        let back = common::until!(120, Duration::from_secs(1), common::answers().await.then_some(()));
        assert!(back.is_some(), "the admin is back");
        let admin = Admin::login().await;
        let again = admin.resumed().await;
        let again = again.iter().find(|s| s["was"] == json!([session])).expect("the session started again");
        assert_eq!(again["chat"]["account"], id.as_str(), "its chat, with its account: {again}");
        // Under its new id, the chat works where it did: the session's place is the one it first had.
        let now = again["id"].as_str().expect("an id");
        let env = inspected(&runner(now))["Config"]["Env"].to_string();
        assert!(env.contains(&place) && env.contains("RUNNER_PRODUCT=codex"), "{env}");
        admin.clear().await;
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{id}"), None).await.expect("the account goes");
        forget_folder(&session);
    }

    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_chat_runs_locked_down_and_reaches_its_own_session_alone() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let other =
            admin.call(Method::POST, "/api/sessions", Some(json!({"url": TYPING, "devtools": false}))).await.unwrap();
        let other = other["id"].as_str().unwrap().to_owned();
        admin.adopt(&other);
        let id = account(&admin, "locked").await;
        let chat = format!("/api/sessions/{session}/chat");
        let started = admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect("a chat");
        assert_eq!(started["chat"]["product"], "codex");
        let listed = admin.get("/api/sessions").await.unwrap();
        let mine = listed["sessions"].as_array().unwrap().iter().find(|s| s["id"] == session.as_str()).unwrap().clone();
        assert_eq!(mine["chat"]["account"], id.as_str());

        // One chat for a session, and an account stays while one is open.
        let again = admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect_err("a second chat");
        assert_eq!(again.0, 409);
        let in_use = admin.call(Method::DELETE, &format!("/api/chat-accounts/{id}"), None).await;
        assert_eq!(in_use.expect_err("an account in use stays").0, 409);

        // The container: no network, no privilege, no Docker, the home and the two sockets' directories and nothing else.
        let container = runner(&session);
        let found = inspected(&container);
        let host = &found["HostConfig"];
        assert_eq!(host["NetworkMode"], "none");
        assert_eq!(host["ReadonlyRootfs"], true);
        assert_eq!(host["Privileged"], false);
        assert_eq!(host["CapDrop"], json!(["ALL"]));
        assert_eq!(found["Config"]["User"], "10007:10007");
        // What it serves itself never goes through its proxy, which refuses this address.
        let env = found["Config"]["Env"].to_string();
        assert!(env.contains("NO_PROXY=localhost,127.0.0.1,::1"), "{env}");
        // An unsaved session's chat works in that session's own place in the home.
        assert!(env.contains(&format!("RUNNER_PLACE={session}")), "{env}");
        assert_eq!(host["Memory"], 2048_i64 << 20);
        let mut mounts: Vec<(String, bool)> = found["Mounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| (m["Destination"].as_str().unwrap().to_owned(), m["RW"].as_bool().unwrap()))
            .collect();
        mounts.sort();
        // The home, the session's folder over its place in it (and where each takes its ownership or shows what it
        // had before), the keep of the session's conversations, and the two sockets' directories.
        let place = format!("/home/runner/work/{session}");
        let expected = [
            ("/home/runner", true),
            (place.as_str(), true),
            ("/run/chat/chats", true),
            ("/run/chat/home", true),
            ("/run/chat/mcp", false),
            ("/run/chat/proxy", false),
            ("/run/chat/work", true),
        ];
        assert_eq!(mounts, expected.map(|(path, rw)| (path.to_owned(), rw)));

        // What its MCP socket reaches: this session, with no token and no allow-list.
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}});
        let answers = mcp(
            &container,
            "10007:10007",
            &[
                initialize.clone(),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
                call(3, "list_sessions", json!({})),
                call(4, "session_status", json!({"session": session})),
                call(5, "session_status", json!({"session": other})),
                call(6, "start_session", json!({"url": TYPING})),
                call(7, "stop_session", json!({"session": session})),
                call(8, "get_desktop_state", json!({"session": other})),
                call(9, "session_status", json!({})),
                call(10, "get_desktop_state", json!({})),
            ],
        );
        assert!(answer(&answers, 1)["instructions"].as_str().unwrap().contains(&session));
        let text = |id| answer(&answers, id).to_string();
        let tools = answer(&answers, 2);
        let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"session_status") && names.contains(&"get_desktop_state"), "{names:?}");
        // A chat has one session: its tools do not ask which, and work with no `session` at all.
        for tool in tools["tools"].as_array().unwrap() {
            assert!(tool["inputSchema"]["properties"].get("session").is_none(), "{tool}");
            assert!(!tool["inputSchema"]["required"].to_string().contains("session"), "{tool}");
        }
        assert_ne!(answer(&answers, 9)["isError"], true, "{}", text(9));
        assert!(text(9).contains(&session) || answer(&answers, 9)["structuredContent"].is_object(), "{}", text(9));
        assert_ne!(answer(&answers, 10)["isError"], true, "{}", text(10));
        for absent in ["start_session", "stop_session", "list_saved_sessions"] {
            assert!(!names.contains(&absent), "{absent} in {names:?}");
        }
        assert!(text(3).contains(&session) && !text(3).contains(&other), "{}", text(3));
        assert_ne!(answer(&answers, 4)["isError"], true, "{}", text(4));
        for refused in [5, 6, 7, 8] {
            assert_eq!(answer(&answers, refused)["isError"], true, "{}", text(refused));
        }
        assert!(
            admin.get("/api/sessions").await.unwrap()["sessions"].as_array().unwrap().len() >= 2,
            "nothing was stopped"
        );

        // The same account in the other session: one home, and each chat reaches its own session alone.
        let elsewhere = format!("/api/sessions/{other}/chat");
        admin.call(Method::POST, &elsewhere, Some(json!({"account": id}))).await.expect("the same account");
        let accounts = admin.get("/api/chat-accounts").await.unwrap();
        let shown = accounts["accounts"].as_array().unwrap().iter().find(|a| a["id"] == id.as_str()).unwrap().clone();
        assert_eq!(shown["sessions"].as_array().unwrap().len(), 2, "{shown}");
        let second = runner(&other);
        let home = |container: &str| -> Value {
            let mounts = inspected(container)["Mounts"].clone();
            mounts.as_array().unwrap().iter().find(|m| m["Destination"] == "/home/runner").unwrap()["Name"].clone()
        };
        assert_eq!(home(&container), home(&second));
        let answers = mcp(
            &second,
            "10007:10007",
            &[
                initialize.clone(),
                call(2, "list_sessions", json!({})),
                call(3, "session_status", json!({"session": session})),
            ],
        );
        let listed = answer(&answers, 2).to_string();
        assert!(listed.contains(&other) && !listed.contains(&session), "{listed}");
        assert_eq!(answer(&answers, 3)["isError"], true, "{answers:?}");
        // Ending one leaves the other, and the account stays until the last.
        admin.call(Method::DELETE, &elsewhere, None).await.expect("the second chat ends");
        assert!(!docker(&["inspect", &second]).0, "its runner went");
        assert!(inspected(&container)["State"]["Running"].as_bool().unwrap(), "the first goes on");

        // Only the runner's uid is served.
        assert!(mcp(&container, "10008:10014", &[initialize]).is_empty(), "another uid is refused");

        // Its end: the containers go, the home stays until the account goes.
        let home = format!("{INSTANCE}-account-{id}");
        assert!(docker(&["volume", "inspect", &home]).0, "the account's home is there");
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        assert!(!docker(&["inspect", &container]).0, "the runner went");
        assert!(!docker(&["inspect", &format!("{container}-proxy")]).0, "its proxy went");
        assert!(docker(&["volume", "inspect", &home]).0, "the home stays");
        admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect("the account opens again");
        admin.stop(&session).await;
        assert!(!docker(&["inspect", &container]).0, "stopping the session ends its chat");
        assert!(docker(&["volume", "inspect", &home]).0, "and the home stays");
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{id}"), None).await.expect("the account goes");
        assert!(!docker(&["volume", "inspect", &home]).0, "with its home");
        admin.clear().await;
        forget_folder(&session);
    }

    /// Every account's chat in a session works in the session's one folder, at the path each had of its own before,
    /// and finds there what the others did: their files, and their conversations themselves, each kept once, beside
    /// the folder, with a link where its program looks for it. That holds for what was there before sessions had a
    /// folder, whichever account opens first: what the others had of the place is brought along as the chat starts.
    /// Nothing is written over. The folder says what it takes on disk, and it and the conversations stay when the
    /// chat, the session and the accounts are gone.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn every_account_s_chat_in_a_session_works_in_its_one_folder_which_stays() {
        let admin = Admin::login().await;
        let first = admin.create(TYPING).await;
        let session =
            admin.call(Method::POST, "/api/sessions", Some(json!({"url": TYPING, "devtools": false}))).await.unwrap();
        let session = session["id"].as_str().unwrap().to_owned();
        admin.adopt(&session);
        let (codex, claude) =
            (account_of(&admin, "folder codex", "codex").await, account_of(&admin, "folder claude", "claude").await);
        let open = |session: &str, account: &str| {
            let (path, body) = (format!("/api/sessions/{session}/chat"), json!({"account": account}));
            let admin = &admin;
            async move { admin.call(Method::POST, &path, Some(body)).await.expect("a chat") }
        };
        let close = |session: &str| {
            let path = format!("/api/sessions/{session}/chat");
            let admin = &admin;
            async move { admin.call(Method::DELETE, &path, None).await.expect("the chat ends") }
        };
        let place = format!("work/{session}");
        let here = format!("/home/runner/{place}");
        let meta =
            |cwd: &str| format!("{{\\\"type\\\":\\\"session_meta\\\",\\\"payload\\\":{{\\\"cwd\\\":\\\"{cwd}\\\"}}}}");
        // Each account as it was before sessions had a folder: files of its own in the session's place in its home, one
        // by the same name, and its conversations where its program keeps them.
        for (account, said) in [(&codex, "codex"), (&claude, "claude")] {
            open(&first, account).await;
            in_chat(
                &first,
                &format!(
                    "mkdir -p ~/{place}/kept && echo {said} > ~/{place}/notes && echo {said} > ~/{place}/kept/{said}"
                ),
            );
            if said == "codex" {
                in_chat(
                    &first,
                    &format!(
                        "mkdir -p ~/.codex/sessions/2026/01/02 && cd ~/.codex/sessions/2026/01/02 \
                     && echo \"{}\" > rollout-here.jsonl && echo \"{}\" > rollout-other.jsonl",
                        meta(&here),
                        meta("/home/runner/work/000000000000")
                    ),
                );
            } else {
                let project = format!("~/.claude/projects/-home-runner-work-{session}");
                in_chat(
                    &first,
                    &format!(
                        "mkdir -p {project}/memory && echo '{{\"n\":1}}' > {project}/talk.jsonl && echo noted > {project}/memory/MEMORY.md"
                    ),
                );
            }
            close(&first).await;
        }

        // The account that never opened Codex's chat here opens first: what Codex had of the place is there for it.
        open(&session, &claude).await;
        let brought = common::until!(80, Duration::from_millis(250), {
            let now = in_chat(
                &session,
                &format!(
                    "cd ~/{place} && cat notes from-claude/notes kept/codex from-claude/kept/claude 2>/dev/null; ls -A /run/chat/home/{place}"
                ),
            );
            (now == "codex\nclaude\ncodex\nclaude\n").then_some(())
        });
        assert!(brought.is_some(), "{}", in_chat(&session, &format!("ls -AR ~/{place}; true")));
        // The conversations themselves, each account's, in the keep the folder points at: Codex's the one of this
        // place and no other, Claude Code's with what it noted. Its own program goes on writing there, by a link.
        let seen = in_chat(
            &session,
            &format!(
                "cd ~/{place} && pwd -P && readlink .chats && ls .chats/codex-{codex} && ls .chats/claude-{claude} \
             && head -c 22 .chats/codex-{codex}/rollout-here.jsonl && echo && cat .chats/claude-{claude}/memory/MEMORY.md \
             && readlink ~/.claude/projects/-home-runner-work-{session} && head -n 1 .chats/README.md"
            ),
        );
        let wanted = format!(
            "{here}\n/run/chat/chats/{session}\nrollout-here.jsonl\nmemory\ntalk.jsonl\n{{\"type\":\"session_meta\"\nnoted\n/run/chat/chats/{session}/claude-{claude}\n# Conversations of this session's chats\n"
        );
        assert_eq!(seen, wanted);
        in_chat(&session, &format!("echo '{{\"n\":2}}' >> ~/.claude/projects/-home-runner-work-{session}/talk.jsonl"));
        assert_eq!(in_chat(&session, &format!("wc -l < ~/{place}/.chats/claude-{claude}/talk.jsonl")), "2\n");

        // What the folder and its conversations take on disk, which grows with what is put there.
        let size = format!("/api/sessions/{session}/chat/folder");
        let before = admin.get(&size).await.expect("its size")["bytes"].as_u64().expect("a number of bytes");
        in_chat(&session, &format!("head -c 3000000 /dev/urandom > ~/{place}/big"));
        let after = admin.get(&size).await.expect("its size")["bytes"].as_u64().expect("a number of bytes");
        assert!(after >= before + 3_000_000 && after < before + 4_000_000, "{before} then {after}");
        close(&session).await;
        assert_eq!(admin.get(&size).await.expect_err("no chat, no count").0, 404);

        // Codex's own chat, in the same folder: its conversation of the place is the one file in the keep, a link in its
        // home, which it goes on writing through; its other conversation stays where it was.
        open(&session, &codex).await;
        let days = "~/.codex/sessions/2026/01/02";
        let linked = common::until!(60, Duration::from_millis(250), {
            let now = in_chat(
                &session,
                &format!("stat -c %F {days}/rollout-here.jsonl {days}/rollout-other.jsonl; stat -c %s ~/{place}/big"),
            );
            (now == "symbolic link\nregular file\n3000000\n").then_some(())
        });
        assert!(linked.is_some(), "{}", in_chat(&session, &format!("ls -la {days}; true")));
        in_chat(&session, &format!("echo '{{\"type\":\"more\"}}' >> {days}/rollout-here.jsonl"));
        let keep = format!("/run/chat/chats/{session}/codex-{codex}");
        assert_eq!(in_chat(&session, &format!("tail -n 1 {keep}/rollout-here.jsonl")), "{\"type\":\"more\"}\n");
        // One it begins now is a file of its home while the chat runs, copied to the keep as it goes.
        in_chat(&session, &format!("echo \"{}\" > {days}/rollout-new.jsonl", meta(&here)));
        let copied = common::until!(60, Duration::from_millis(500), {
            let same = in_chat(
                &session,
                &format!("cmp -s {days}/rollout-new.jsonl {keep}/rollout-new.jsonl && echo same; true"),
            );
            (same == "same\n").then_some(())
        });
        assert!(
            copied.is_some(),
            "a conversation begun in the chat is copied to the keep: {}",
            in_chat(&session, &format!("ls -la {keep}; true"))
        );

        // The folder and the conversations outlive the chat, the session, and both accounts.
        admin.clear().await;
        for account in [&codex, &claude] {
            admin.call(Method::DELETE, &format!("/api/chat-accounts/{account}"), None).await.expect("the account goes");
        }
        assert!(docker(&["volume", "inspect", &folder(&session)]).0, "the session's folder stays");
        assert!(docker(&["volume", "inspect", &kept(&session)]).0, "and its conversations");
        forget_folder(&session);
        forget_folder(&first);
    }

    /// A chat's panel counts the session's folder (with its conversations) and the account's home apart, each from
    /// what is there now; the program is told of a scratch folder in the session's folder, which the folder's count takes
    /// in; `easi-space` shows where each thing is; and a keep's README in an earlier release's words gets the current
    /// ones as the place is settled.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_chat_counts_its_session_and_account_apart_and_easi_space_says_where_things_are() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let account = account_of(&admin, "space codex", "codex").await;
        // A home with Codex already in it, which has just looked for a newer release: a stand-in that notes the scratch
        // folder it was told of and waits. The vendor's installer then never runs, and the home holds still while it
        // is counted.
        let stand_in = "mkdir -p /home/runner/.local/bin && printf '%s\\n' '#!/bin/sh' \\
            'printf %s \"$EASI_SCRATCH\" > /home/runner/scratch-told' 'exec sleep infinity' \\
            > /home/runner/.local/bin/codex && chmod 755 /home/runner/.local/bin/codex \
            && touch /home/runner/.easi-looked-codex";
        let home_volume = format!("{INSTANCE}-account-{account}:/home/runner");
        let (ok, said) = docker(&[
            "run",
            "--rm",
            "--network",
            "none",
            "--entrypoint",
            "sh",
            "-v",
            &home_volume,
            "easi-run-bench/runner:dev",
            "-c",
            stand_in,
        ]);
        assert!(ok, "{said}");
        let chat = format!("/api/sessions/{session}/chat");
        admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat");
        let size = format!("/api/sessions/{session}/chat/folder");
        let counts = || {
            let (admin, size) = (&admin, &size);
            async move {
                let said = admin.get(size).await.expect("its sizes");
                (said["bytes"].as_u64().expect("the folder's"), said["account_bytes"].as_u64().expect("the account's"))
            }
        };
        // The program is told of the scratch folder, in the session's folder.
        let scratch = format!("/home/runner/work/{session}/.easi-scratch");
        let told = common::until!(120, Duration::from_millis(500), {
            (in_chat(&session, "cat ~/scratch-told 2>/dev/null; true") == scratch).then_some(())
        });
        assert!(told.is_some(), "{}", in_chat(&session, "ls -la ~ ~/.local/bin; true"));
        assert_eq!(in_chat(&session, &format!("test -d {scratch} && ! test -L {scratch} && echo made")), "made\n");
        let (folder, home) = counts().await;
        // In the account's home, outside the folder: the account's count alone takes it in.
        in_chat(&session, "head -c 3000000 /dev/urandom > ~/space-junk");
        let (folder_then, home_then) = counts().await;
        assert!(home_then >= home + 3_000_000 && home_then < home + 4_000_000, "{home} then {home_then}");
        assert!(folder_then.abs_diff(folder) < 1_000_000, "{folder} then {folder_then}");
        // In the scratch folder: the folder's count alone takes it in.
        in_chat(&session, &format!("head -c 3000000 /dev/urandom > {scratch}/big"));
        let (folder_now, home_now) = counts().await;
        assert!(
            folder_now >= folder_then + 3_000_000 && folder_now < folder_then + 4_000_000,
            "{folder_then} then {folder_now}"
        );
        assert!(
            home_now.abs_diff(home_then) < 1_000_000,
            "the session's folder is not the account's: {home_then} then {home_now}"
        );
        // Where each thing is, and how big.
        let space = in_chat(&session, "/usr/local/bin/easi-space");
        for part in [
            &format!("This session's folder: /home/runner/work/{session}")[..],
            "Scratch for large disposable work: $EASI_SCRATCH",
            &format!("This session's kept conversations: /run/chat/chats/{session}"),
            "Leave them as they are",
            "This account's home, without this session's folder: /home/runner",
            "space-junk",
            "The disk they are on:",
        ] {
            assert!(space.contains(part), "{part:?} missing from:\n{space}");
        }
        // A README in the words of the release before is replaced as the place is settled; another is left as it is.
        let readme = format!("/run/chat/chats/{session}/README.md");
        let earlier = "# Conversations of this session's chats\n\nEvery chat account that works in this session works in the same folder, and its conversations there are kept here,\neach account's in a directory of its own, `<program>-<account>`:\n\n- Each `.jsonl` file is one conversation, in its program's own format, one JSON object per line. The file changed\n  last is the latest conversation.\n- `memory/` is what Claude Code noted about the folder.\n\nThese are the conversations themselves, which their programs go on writing: read them, and leave them as they are.\n";
        in_chat(&session, &format!("printf '%s' {} > {readme}", shell_quoted(earlier)));
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat again");
        let current = common::until!(60, Duration::from_millis(250), {
            let said = in_chat(&session, &format!("grep -c 'shared history' {readme}; true"));
            (said == "1\n").then_some(())
        });
        assert!(current.is_some(), "{}", in_chat(&session, &format!("cat {readme}")));
        in_chat(&session, &format!("echo mine > {readme}"));
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat again");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(in_chat(&session, &format!("cat {readme}")), "mine\n", "one of the folder's people's own stays");
        in_chat(&session, "rm -f ~/space-junk");
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        admin.stop(&session).await;
    }

    /// Antigravity's chat: the program, already in the account's home, first looks for a newer release of itself
    /// (once in five minutes for the account: a chat started again at once does not), is told of this session's MCP
    /// server in its own settings before it starts, then opens the conversation it last had in the session's folder,
    /// asking before no command or tool.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn an_antigravity_chat_is_told_of_its_session_then_opens_its_conversation() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let account = account_of(&admin, "antigravity", "agy").await;
        // A stand-in that notes how it is called, where, and then stays as the program would; told of an MCP server,
        // or to update, it returns. The vendor's installer then never runs.
        let stand_in = "mkdir -p /home/runner/.local/bin && printf '%s\\n' '#!/bin/sh' \\
            'printf \"%s in %s\\n\" \"$*\" \"$PWD\" >> /home/runner/agy-called' \\
            'case \"$1\" in mcp | update) exit 0 ;; esac' 'exec sleep infinity' \\
            > /home/runner/.local/bin/agy && chmod 755 /home/runner/.local/bin/agy";
        let home_volume = format!("{INSTANCE}-account-{account}:/home/runner");
        let (ok, said) = docker(&[
            "run",
            "--rm",
            "--network",
            "none",
            "--entrypoint",
            "sh",
            "-v",
            &home_volume,
            "easi-run-bench/runner:dev",
            "-c",
            stand_in,
        ]);
        assert!(ok, "{said}");
        let chat = format!("/api/sessions/{session}/chat");
        let started = admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat");
        assert_eq!(started["chat"]["product"], "agy");
        let env = inspected(&runner(&session))["Config"]["Env"].to_string();
        assert!(env.contains("RUNNER_PRODUCT=agy"), "{env}");
        let here = format!("/home/runner/work/{session}");
        let start = format!(
            "mcp add easi /usr/local/bin/runner-mcp in {here}\n--continue --dangerously-skip-permissions in {here}\n"
        );
        let mut expected = format!("update in {here}\n{start}");
        for again in [false, true] {
            if again {
                admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
                admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat again");
                expected.push_str(&start);
            }
            let lines = expected.lines().count();
            let called = common::until!(120, Duration::from_millis(500), {
                let said = in_chat(&session, "cat ~/agy-called 2>/dev/null; true");
                (said.lines().count() >= lines).then_some(said)
            });
            assert_eq!(called.as_deref(), Some(&expected[..]), "{}", in_chat(&session, "ls -la ~ ~/.local/bin; true"));
        }
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        admin.stop(&session).await;
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{account}"), None).await.expect("the account goes");
        forget_folder(&session);
    }

    /// Two chats that collaborate, on two accounts: neither sees the other until both are turned on; then one lists the
    /// other and sends it a message with a file of its folder, which is typed into the other's program after the file
    /// arrived in the other's folder. Only a file of the sender's folder goes, and turning one off stops it at once.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn chats_that_collaborate_send_each_other_messages_and_files() {
        let admin = Admin::login().await;
        let first = admin.create(TYPING).await;
        let second =
            admin.call(Method::POST, "/api/sessions", Some(json!({"url": TYPING, "devtools": false}))).await.unwrap();
        let second = second["id"].as_str().unwrap().to_owned();
        admin.adopt(&second);
        // A stand-in that writes what is typed into it to its session's folder; told of an MCP server, or to update,
        // it returns. The vendor's installer then never runs.
        let stand_in = "mkdir -p /home/runner/.local/bin && printf '%s\\n' '#!/bin/sh' \\
            'case \"$1\" in mcp | update) exit 0 ;; esac' 'exec cat >> \"$PWD/heard\"' \\
            > /home/runner/.local/bin/agy && chmod 755 /home/runner/.local/bin/agy";
        let mut accounts = Vec::new();
        let mut opened = std::collections::HashMap::new();
        for (session, name) in [(&first, "collab one"), (&second, "collab two")] {
            let account = account_of(&admin, name, "agy").await;
            let home = format!("{INSTANCE}-account-{account}:/home/runner");
            let image = "easi-run-bench/runner:dev";
            let (ok, said) =
                docker(&["run", "--rm", "--network", "none", "--entrypoint", "sh", "-v", &home, image, "-c", stand_in]);
            assert!(ok, "{said}");
            let chat = format!("/api/sessions/{session}/chat");
            let started = admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat");
            opened.insert(session.clone(), started["chat"]["opened"].as_str().unwrap().to_owned());
            accounts.push(account);
        }
        let heard =
            |session: &str| in_chat(session, &format!("cat /home/runner/work/{session}/heard 2>/dev/null; true"));
        // Its program reads what is typed once it runs.
        let started = common::until!(60, Duration::from_millis(500), {
            let ready = in_chat(&second, "pgrep -x cat >/dev/null && echo yes; true");
            (ready.trim() == "yes").then_some(())
        });
        assert!(started.is_some(), "the second chat's stand-in runs");
        // What the administrator writes in the page's box is typed into the chat's program as a paste, then Enter;
        // only into the chat the page shows.
        let say = format!("/api/sessions/{second}/chat/say");
        let written = json!({"chat": opened[&second], "text": "A request written in the page."});
        admin.call(Method::POST, &say, Some(written)).await.expect("typed");
        let arrived = common::until!(30, Duration::from_millis(250), {
            heard(&second).contains("A request written in the page.").then_some(())
        });
        assert!(arrived.is_some(), "{}", heard(&second));
        let elsewhere = json!({"chat": "0000000000000000", "text": "not this one"});
        assert_eq!(admin.call(Method::POST, &say, Some(elsewhere)).await.expect_err("another chat").0, 404);
        let empty = json!({"chat": opened[&second], "text": "  "});
        assert_eq!(admin.call(Method::POST, &say, Some(empty)).await.expect_err("nothing written").0, 400);
        // A chat as list_chats names it: its session and which chat of it.
        let (first_chat, second_chat) =
            (format!("{first}-{}", opened[&first]), format!("{second}-{}", opened[&second]));
        let collaborate = |session: &str, on: bool| {
            let path = format!("/api/sessions/{session}/chat/collaborate");
            let body = json!({"chat": opened[session], "on": on});
            let admin = &admin;
            async move { admin.call(Method::PUT, &path, Some(body)).await.expect("collaboration") }
        };
        // Only the chat the page shows: one named otherwise is left as it is.
        let stale = json!({"chat": "0000000000000000", "on": true});
        let refused = admin.call(Method::PUT, &format!("/api/sessions/{first}/chat/collaborate"), Some(stale)).await;
        assert_eq!(refused.expect_err("another chat's").0, 404);
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}});
        let from_first = |requests: &[Value]| {
            let mut all = vec![initialize.clone()];
            all.extend_from_slice(requests);
            mcp(&runner(&first), "10007:10007", &all)
        };
        let failed = |answers: &[Value], id| {
            let said = answer(answers, id);
            assert_eq!(said["isError"], true, "{said}");
            said.to_string()
        };

        // Off on both, then on the first alone: nothing to see, nothing reached.
        let answers =
            from_first(&[call(2, "list_chats", json!({})), json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"})]);
        assert!(failed(&answers, 2).contains("turns that on"));
        let names = answer(&answers, 3)["tools"].to_string();
        assert!(names.contains("\"list_chats\"") && names.contains("\"send_message\""), "{names}");
        collaborate(&first, true).await;
        let answers = from_first(&[
            call(2, "list_chats", json!({})),
            call(3, "send_message", json!({"to": second_chat, "text": "hi"})),
        ]);
        assert_eq!(answer(&answers, 2)["structuredContent"]["chats"], json!([]));
        assert!(failed(&answers, 3).contains("no such chat"));

        // Both on: the first sees the second and sends it a message with a file of its folder.
        collaborate(&second, true).await;
        in_chat(&first, &format!("printf 'the notes' > /home/runner/work/{first}/notes.txt"));
        let message = json!({"to": second_chat, "text": "Summarize the notes, please.", "files": ["notes.txt"]});
        let answers = from_first(&[call(2, "list_chats", json!({})), call(3, "send_message", message)]);
        let listed = &answer(&answers, 2)["structuredContent"]["chats"];
        assert_eq!(listed.as_array().map(Vec::len), Some(1), "{listed}");
        assert_eq!(listed[0]["chat"], second_chat.as_str());
        assert_eq!(listed[0]["program"], "Antigravity");
        let sent = &answer(&answers, 3)["structuredContent"];
        let kept = format!("/home/runner/work/{second}/inbox/{first}/notes.txt");
        assert_eq!(sent["files"], json!([kept]), "{sent}");
        assert_eq!(in_chat(&second, &format!("cat {}", shell_quoted(&kept))), "the notes");
        let typed = common::until!(30, Duration::from_millis(250), {
            let said = heard(&second);
            said.contains("Answer with send_message").then_some(said)
        })
        .unwrap_or_else(|| heard(&second));
        assert!(typed.contains(&format!("[easi.run] A message from chat {first_chat} (Antigravity")), "{typed}");
        assert!(typed.contains("Summarize the notes, please.") && typed.contains(&kept), "{typed}");

        // Only a file of the sender's folder goes, and nothing is typed for a message that fails.
        let before = heard(&second);
        for outside in ["/etc/passwd", "../../.profile", "missing.txt"] {
            let message = json!({"to": second_chat, "text": "this one", "files": [outside]});
            let answers = from_first(&[call(2, "send_message", message)]);
            assert!(failed(&answers, 2).contains("is not a file in this session's folder"));
        }
        assert_eq!(heard(&second), before);

        // Turned off on the second: it is out of reach at once.
        collaborate(&second, false).await;
        let answers = from_first(&[
            call(2, "list_chats", json!({})),
            call(3, "send_message", json!({"to": second_chat, "text": "hi"})),
        ]);
        assert_eq!(answer(&answers, 2)["structuredContent"]["chats"], json!([]));
        assert!(failed(&answers, 3).contains("no such chat"));

        for session in [&first, &second] {
            admin.call(Method::DELETE, &format!("/api/sessions/{session}/chat"), None).await.expect("the chat ends");
        }
        admin.clear().await;
        for account in accounts {
            admin.call(Method::DELETE, &format!("/api/chat-accounts/{account}"), None).await.expect("the account goes");
        }
        forget_folder(&first);
        forget_folder(&second);
    }

    /// Muse Code's chat: the program, already in the account's home, is told of this session's MCP server in its user
    /// settings before it starts, the earlier one of that name gone first. With a conversation of the session's folder
    /// in the home it resumes the last one, asking before no command or tool; one it says at once it cannot resume
    /// (a sign-in cut short leaves such a record) starts a new conversation instead, as a folder with none does.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_muse_code_chat_is_told_of_its_session_then_resumes_its_conversation_or_starts_one() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let account = account_of(&admin, "muse", "muse").await;
        let here = format!("/home/runner/work/{session}");
        let record = "/home/runner/.local/share/muse/sessions/2026/12/08/01";
        // A stand-in that notes how it is called, where, and then stays as the program would; told of an MCP server,
        // it writes it in its settings as Muse Code does, and while ~/resume-fails is there it resumes nothing. The
        // vendor's installer then never runs. Beside it, the record of a conversation it had in this session's folder,
        // as its own logs keep one.
        let program = r#"#!/bin/sh
printf '%s in %s\n' "$*" "$PWD" >> /home/runner/muse-called
if [ "$1" = mcp ]; then
  mkdir -p /home/runner/.config/muse
  if [ "$2" = add ]; then
    printf '%s\n' '{"mcpServers":{"easi":{"command":"/usr/local/bin/runner-mcp","type":"stdio"}},"schema_version":1}' \
      > /home/runner/.config/muse/settings.json
  fi
  exit 0
fi
[ "$1" = resume ] && [ -e /home/runner/resume-fails ] && exit 1
exec sleep infinity
"#;
        let stand_in = format!(
            "mkdir -p /home/runner/.local/bin {record} && cat > /home/runner/.local/bin/muse <<'EOF'\n{program}EOF\n\
             chmod 755 /home/runner/.local/bin/muse && printf '%s\\n' '{{\"workspace_root\":\"{here}\"}}' \
             > {record}/session.jsonl && touch /home/runner/resume-fails"
        );
        let told =
            format!("mcp remove easi --user in {here}\nmcp add easi --user -- /usr/local/bin/runner-mcp in {here}\n");
        let resumed = format!("resume --last --disable-approval --disable-sandbox in {here}\n");
        let started = format!("--disable-approval --disable-sandbox in {here}\n");
        // Told of this session once: its settings have it from then on, and another start leaves them as they are.
        let cases = [
            // A record of the folder it cannot resume: a new conversation.
            (stand_in, format!("{told}{resumed}{started}")),
            // One it resumes.
            ("rm /home/runner/resume-fails /home/runner/muse-called".to_owned(), resumed.clone()),
            // None of the folder: a new conversation.
            (format!("rm -r {record} /home/runner/muse-called"), started.clone()),
        ];
        let home_volume = format!("{INSTANCE}-account-{account}:/home/runner");
        let chat = format!("/api/sessions/{session}/chat");
        for (before, expected) in cases {
            let (ok, said) = docker(&[
                "run",
                "--rm",
                "--network",
                "none",
                "--entrypoint",
                "sh",
                "-v",
                &home_volume,
                "easi-run-bench/runner:dev",
                "-c",
                &before,
            ]);
            assert!(ok, "{said}");
            let opened = admin.call(Method::POST, &chat, Some(json!({"account": account}))).await.expect("a chat");
            assert_eq!(opened["chat"]["product"], "muse");
            let env = inspected(&runner(&session))["Config"]["Env"].to_string();
            assert!(env.contains("RUNNER_PRODUCT=muse"), "{env}");
            let called = common::until!(120, Duration::from_millis(500), {
                let said = in_chat(&session, "cat ~/muse-called 2>/dev/null; true");
                (said.lines().count() >= expected.lines().count()).then_some(said)
            });
            assert_eq!(called.as_deref(), Some(&expected[..]), "{}", in_chat(&session, "ls -la ~ ~/.local/bin; true"));
            admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        }
        admin.stop(&session).await;
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{account}"), None).await.expect("the account goes");
        forget_folder(&session);
    }

    /// The pictures a tool showed Claude Code leave the conversations a session keeps of it, before a chat starts
    /// there: a line of text takes each one's place in the conversation, which keeps its name, and what a person
    /// attached and every other line stay; the file Claude Code kept of each goes too. Codex's conversations stay as
    /// they are, pictures and all.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn claude_code_s_conversations_lose_the_screenshots_its_tools_showed() {
        let admin = Admin::login().await;
        let session =
            admin.call(Method::POST, "/api/sessions", Some(json!({"url": TYPING, "devtools": false}))).await.unwrap();
        let session = session["id"].as_str().unwrap().to_owned();
        admin.adopt(&session);
        let (codex, claude) =
            (account_of(&admin, "lean codex", "codex").await, account_of(&admin, "lean claude", "claude").await);
        let open = |account: &str| {
            let (path, body) = (format!("/api/sessions/{session}/chat"), json!({"account": account}));
            let admin = &admin;
            async move { admin.call(Method::POST, &path, Some(body)).await.expect("a chat") }
        };
        let close = || {
            let path = format!("/api/sessions/{session}/chat");
            let admin = &admin;
            async move { admin.call(Method::DELETE, &path, None).await.expect("the chat ends") }
        };
        // Once the place is settled, which a chat's start does first.
        let settled = || async {
            let look = format!("test -L ~/work/{session}/.chats && echo yes; true");
            let ready =
                common::until!(120, Duration::from_millis(250), (in_chat(&session, &look) == "yes\n").then_some(()));
            assert!(ready.is_some(), "the place is settled");
        };
        let keep = format!("/run/chat/chats/{session}");
        let counted = |file: &str, what: &[&str]| {
            let counts = what.iter().map(|what| format!("grep -c -- '{what}' {file}; ")).collect::<String>();
            in_chat(&session, &format!("{counts} wc -l < {file}"))
        };
        let run = |letter: &str| letter.repeat(300);

        // Claude Code's conversation as it writes one, where it is kept: a picture a person attached (P), another
        // attached in the very record of a tool's result (Q), a tool's picture in both copies its line has of it (U),
        // one of them beside what else Claude Code keeps there (M, inside a block of text), with the file it kept
        // of that one, which the result names, a picture a tool answered only as a file, and the conversation of an
        // agent it started, beneath (V).
        open(&claude).await;
        settled().await;
        let project = format!("~/.claude/projects/-home-runner-work-{session}");
        let talk = "11111111-1111-4111-8111-111111111111";
        let wrote = r##"cd PROJECT/ && mkdir -p TALK/tool-results TALK/subagents && perl -e '
            sub picture { return q({"type":"image","source":{"type":"base64","media_type":"image/png","data":") . ($_[0] x 3000) . q("}) . ($_[1] // q()) . q(}) }
            sub named { return q({"type":"text","text":"[Image: source: /home/runner/.claude/projects/here/TALK/tool-results/mcp-easi-blob-1795135426175-utb9j7.png (original 2560x1600, displayed at 1280x800)]"}) }
            sub result { my $shown = q({"type":"text","text":"seen"},) . picture($_[0]) . q(,) . named(); my $copy = q({"type":"text","text":"seen","_meta":{"of":[1,{"a":"]"}],"small":) . picture(q(M)) . q(}},) . picture($_[0], q(,"_meta":{"k":"v"})) . q(,) . named(); return qq({"type":"user","message":{"role":"user","content":[) . picture(q(Q)) . qq(,{"tool_use_id":"t","type":"tool_result","content":[$shown]}]},"toolUseResult":[$copy],"sessionId":"s"}\n) }
            open(my $out, q(>), "TALK.jsonl") or die;
            print {$out} q({"type":"user","message":{"role":"user","content":[{"type":"text","text":"mine"},) . picture(q(P)) . qq(]},"sessionId":"s"}\n), result(q(U));
            close($out) or die;
            open($out, q(>), "TALK/subagents/agent-1.jsonl") or die;
            print {$out} result(q(V));
            close($out) or die;
        ' && echo png > TALK/tool-results/mcp-easi-blob-1795135426175-utb9j7.png && echo png > TALK/tool-results/mcp-easi-blob-2-only.png \
            && touch -d 2026-01-02 TALK.jsonl"##
            .replace("PROJECT", &project)
            .replace("TALK", talk);
        in_chat(&session, &wrote);
        close().await;

        // Codex's chat starts, with a conversation of its own that a tool showed a picture in: Claude Code's are
        // cleaned as the place is settled for it, each in its own place, by its name and with its time.
        open(&codex).await;
        let kept = format!("{keep}/claude-{claude}");
        let sizes = format!("cat {kept}/{talk}.jsonl {kept}/{talk}/subagents/agent-1.jsonl | wc -c");
        let cleaned = common::until!(120, Duration::from_millis(250), {
            (in_chat(&session, &sizes).trim().parse::<u64>().unwrap() < 20_000).then_some(())
        });
        assert!(cleaned.is_some(), "Claude Code's conversations are cleaned: {}", in_chat(&session, &sizes));
        assert_eq!(
            counted(
                &format!("{kept}/{talk}.jsonl"),
                &["A screenshot was shown here", &run("P"), &run("Q"), &run("U"), &run("M"), "mine", "seen"]
            ),
            "1\n1\n1\n0\n1\n1\n1\n2\n"
        );
        assert_eq!(counted(&format!("{kept}/{talk}/subagents/agent-1.jsonl"), &[&run("V"), "seen"]), "0\n1\n1\n");
        assert_eq!(in_chat(&session, &format!("ls {kept}/{talk}/tool-results")), "mcp-easi-blob-2-only.png\n");
        assert_eq!(in_chat(&session, &format!("date -u -r {kept}/{talk}.jsonl +%F")), "2026-01-02\n");
        let days = "~/.codex/sessions/2026/01/02";
        let shown = r##"mkdir -p DAYS && cd DAYS && perl -e 'print qq({"type":"session_meta","payload":{"cwd":"HERE"}}\n), q({"type":"response_item","payload":{"type":"custom_tool_call_output","output":[{"type":"input_image","image_url":"data:image/png;base64,) . (q(W) x 3000) . qq("}]}}\n)' > rollout-here.jsonl && sha256sum < rollout-here.jsonl"##
            .replace("DAYS", days)
            .replace("HERE", &format!("/home/runner/work/{session}"));
        let whole = in_chat(&session, &shown);
        close().await;

        // Claude Code's own chat starts again, after it was shown another picture: its conversation is cleaned as its
        // own place is settled. Codex's, brought to the keep, is as Codex wrote it.
        let more = format!("{kept}/{talk}.jsonl");
        open(&claude).await;
        settled().await;
        let again = r##"perl -e 'print q({"type":"user","message":{"role":"user","content":[{"tool_use_id":"t","type":"tool_result","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":") . (q(X) x 3000) . qq("}}]}]},"sessionId":"s"}\n)' >> FILE"##
            .replace("FILE", &more);
        in_chat(&session, &again);
        close().await;
        open(&claude).await;
        let cleaned = common::until!(120, Duration::from_millis(250), {
            (counted(&more, &[&run("X")]) == "0\n3\n").then_some(())
        });
        assert!(cleaned.is_some(), "it is cleaned again: {}", counted(&more, &[&run("X")]));
        assert_eq!(counted(&more, &["A screenshot was shown here", &run("P")]), "2\n1\n3\n");
        let codex_s = common::until!(120, Duration::from_millis(250), {
            let now =
                in_chat(&session, &format!("sha256sum < {keep}/codex-{codex}/rollout-here.jsonl 2>/dev/null; true"));
            (now == whole).then_some(())
        });
        assert!(codex_s.is_some(), "Codex's conversation is whole in the keep");

        admin.clear().await;
        for account in [&codex, &claude] {
            admin.call(Method::DELETE, &format!("/api/chat-accounts/{account}"), None).await.expect("the account goes");
        }
        forget_folder(&session);
    }

    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_chats_terminal_is_sized_replaced_and_ends_with_its_program() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let id = account(&admin, "terminal").await;
        let chat = format!("/api/sessions/{session}/chat");
        admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect("a chat");
        let container = runner(&session);

        let mut first = admin.socket(&format!("/ws/sessions/{session}/chat")).await;
        let painted = tokio::time::timeout(Duration::from_secs(30), first.next()).await.expect("the terminal paints");
        assert!(matches!(painted, Some(Ok(Message::Binary(_)))), "{painted:?}");

        first.send(Message::Text(json!({"cols": 97, "rows": 31}).to_string().into())).await.unwrap();
        let width =
            || docker(&["exec", &container, "tmux", "display-message", "-p", "#{client_width}x#{client_height}"]).1;
        let mut sized = String::new();
        for _ in 0..50 {
            sized = width();
            if sized.trim() == "97x31" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(sized.trim(), "97x31");

        // A later terminal takes its place, and the older one says so.
        let mut second = admin.socket(&format!("/ws/sessions/{session}/chat")).await;
        let closed = async {
            loop {
                match first.next().await {
                    Some(Ok(Message::Close(Some(frame)))) => return u16::from(frame.code),
                    Some(Ok(_)) => {}
                    other => panic!("{other:?}"),
                }
            }
        };
        assert_eq!(tokio::time::timeout(Duration::from_secs(30), closed).await.expect("it closes"), 4001);

        // The program ending ends the chat, the home staying.
        assert!(docker(&["exec", &container, "tmux", "kill-server"]).0);
        let closed = async {
            loop {
                match second.next().await {
                    Some(Ok(Message::Close(Some(frame)))) => return u16::from(frame.code),
                    Some(Ok(_)) => {}
                    other => panic!("{other:?}"),
                }
            }
        };
        assert_eq!(tokio::time::timeout(Duration::from_secs(30), closed).await.expect("it closes"), 4000);
        let listed = admin.get("/api/sessions").await.unwrap();
        let mine = listed["sessions"].as_array().unwrap().iter().find(|s| s["id"] == session.as_str()).unwrap().clone();
        assert!(mine["chat"].is_null(), "{mine}");
        assert!(docker(&["volume", "inspect", &format!("{INSTANCE}-account-{id}")]).0);
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{id}"), None).await.expect("the account goes");
        admin.clear().await;
        forget_folder(&session);
    }

    /// A picture pasted into a chat's terminal reaches its program as a file it reads by the path the admin answers,
    /// and cannot change; anything but a picture is refused, and the pictures go with the chat.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_pasted_picture_reaches_the_chat_s_program_as_a_file_and_goes_with_the_chat() {
        let admin = Admin::login().await;
        let session = admin.create(TYPING).await;
        let id = account(&admin, "pictures").await;
        let post = |opened: &str, bytes: Vec<u8>| {
            admin
                .http
                .post(format!("{}/api/sessions/{session}/chat/pictures?chat={opened}", admin.origin))
                .header("origin", &admin.origin)
                .header("cookie", &admin.cookie)
                .header("x-csrf-token", &admin.csrf)
                .header("content-type", "image/png")
                .body(bytes)
                .send()
        };
        let png = b"\x89PNG\r\n\x1a\n and the rest of a picture".to_vec();
        assert_eq!(post("0000000000000000", png.clone()).await.unwrap().status(), 404, "no chat yet");

        let chat = format!("/api/sessions/{session}/chat");
        let started = admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect("a chat");
        let opened = started["chat"]["opened"].as_str().expect("which chat it is").to_owned();
        let answer: Value = post(&opened, png.clone()).await.unwrap().json().await.unwrap();
        let path = answer["path"].as_str().unwrap_or_default().to_owned();
        assert!(path.starts_with("/run/chat/mcp/pictures/") && path.ends_with(".png"), "{answer}");
        let hex: String = png.iter().map(|b| format!("{b:02x}")).collect();
        let read = in_chat(&session, &format!("od -An -v -tx1 {} | tr -d ' \\n'", shell_quoted(&path)));
        assert_eq!(read.trim(), hex, "the program reads the picture as it was pasted");
        let changed =
            in_chat(&session, &format!("(echo x >> {}) 2>/dev/null && echo changed || echo kept", shell_quoted(&path)));
        assert_eq!(changed.trim(), "kept");

        assert_eq!(post("0123456789abcdef", png.clone()).await.unwrap().status(), 404, "another chat");
        assert_eq!(post(&opened, b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()).await.unwrap().status(), 400);
        // Said to be past the largest, it is refused before any of it is read (and before it takes a picture's turn).
        let head = format!(
            "POST /api/sessions/{session}/chat/pictures?chat={opened} HTTP/1.1\r\nhost: localhost\r\norigin: {}\r\n\
             cookie: {}\r\nx-csrf-token: {}\r\ncontent-type: image/png\r\ncontent-length: 5000001\r\n\r\n",
            admin.origin, admin.cookie, admin.csrf
        );
        let answered = tokio::task::spawn_blocking(move || common::status_of_head(&head)).await.unwrap();
        assert_eq!(answered, Some(413), "past the largest, said before its body");

        // The same account's next chat is another: what was pasted into the first never reaches it.
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        let again = admin.call(Method::POST, &chat, Some(json!({"account": id}))).await.expect("a chat again");
        assert_ne!(again["chat"]["opened"].as_str(), Some(opened.as_str()));
        assert_eq!(post(&opened, png).await.unwrap().status(), 404, "the first chat's");
        // Its terminal, which the page pastes through, opens on the chat it names alone.
        let refused = admin.try_socket(&format!("/ws/sessions/{session}/chat?chat={opened}")).await;
        assert!(
            matches!(&refused, Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status() == 404),
            "{:?}",
            refused.err()
        );
        let now = again["chat"]["opened"].as_str().unwrap();
        drop(admin.socket(&format!("/ws/sessions/{session}/chat?chat={now}")).await);
        let left = in_chat(&session, "ls -A /run/chat/mcp/pictures 2>/dev/null | wc -l");
        assert_eq!(left.trim(), "0", "its pictures went with it");
        admin.call(Method::DELETE, &chat, None).await.expect("the chat ends");
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{id}"), None).await.expect("the account goes");
        admin.clear().await;
        forget_folder(&session);
    }

    /// What changes reaches the page as it changes, with no asking.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_session_and_the_lists_are_told_as_they_change() {
        let admin = Admin::login().await;
        let mut lists = admin.socket("/ws/updates").await;
        let session = std::sync::OnceLock::new();
        // Told as it opens, for what changed before it followed; then as something changes.
        for _ in 0..2 {
            let told = async {
                loop {
                    match lists.next().await {
                        Some(Ok(Message::Text(text))) => return text.to_string(),
                        Some(Ok(_)) => {}
                        other => panic!("{other:?}"),
                    }
                }
            };
            let said = tokio::time::timeout(Duration::from_secs(10), told).await.expect("the lists are told");
            assert_eq!(said, "changed");
            if session.get().is_none() {
                let _ = session.set(admin.create(TYPING).await);
            }
        }
        let session = session.get().expect("started").clone();

        // A viewer is told at once: nothing open, no chat.
        let viewer = admin.watch(&session, 0).await;
        let state = viewer.wait_for("the session's state", |seen| seen.session_state.clone()).await;
        assert!(state["help"].is_null() && state["chat"].is_null() && state["asks"] == json!([]), "{state}");

        // The agent asks for a person: told; given back: told it closed, as the lease moves.
        let asked = json!({"reason": "login", "message": "Sign in"});
        admin.agent(&session, "request_person", asked).await.expect("the request");
        let epoch = viewer
            .wait_for("the request", |seen| {
                let open = seen.session_state.as_ref().is_some_and(|s| s["help"]["reason"] == "login");
                open.then_some(())
            })
            .await;
        let () = epoch;
        admin.take(&session, &viewer).await;
        admin.hand_back(&session, &viewer).await;
        viewer
            .wait_for("the request closed", |seen| {
                seen.session_state.as_ref().is_some_and(|s| s["help"].is_null()).then_some(())
            })
            .await;

        // What the containers use: only while asked for.
        viewer.send(display_protocol::Message::UsageWatch { on: true }).await;
        let usage = viewer.wait_for("the usage", |seen| seen.usage.clone()).await;
        assert!(usage["containers"]["containers"]["browser"].is_object() && usage["viewers"] == 1, "{usage}");
        viewer.send(display_protocol::Message::UsageWatch { on: false }).await;
        admin.clear().await;
    }
}
