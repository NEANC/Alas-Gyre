/// 即使 WebUI 在本机，IPv6 也不应进入网络连接。
#[test]
fn rejects_ipv6_webui() {
    for url in [
        "http://[::1]",
        "https://[fd00::1]",
        "http://[::ffff:127.0.0.1]",
    ] {
        assert!(Alas::new(url, "").is_err(), "{url}");
    }
}

use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

/// 使用本地 WebSocket 逐帧验证原生请求和回调顺序。
async fn serve(frames: Vec<Value>) -> (Alas, JoinHandle<()>) {
    serve_sessions(vec![frames]).await
}

/// 每个 WebUI 连接独立校验回调，防止跨会话使用旧按钮。
async fn serve_sessions(sessions: Vec<Vec<Value>>) -> (Alas, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let client = Alas::new(&base, "secret").unwrap();
    let server = tokio::spawn(async move {
        for frames in sessions {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, |request: &Request, response: Response| {
                assert_eq!(request.uri(), "/?app=index&session=NEW");
                assert_eq!(request.headers()["Origin"], base);
                Ok(response)
            })
            .await
            .unwrap();
            for frame in frames {
                if frame.get("event").is_some() {
                    let message = ws.next().await.unwrap().unwrap();
                    assert_eq!(
                        serde_json::from_str::<Value>(message.to_text().unwrap()).unwrap(),
                        frame
                    );
                } else {
                    ws.send(Message::text(frame.to_string())).await.unwrap();
                }
            }
            assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));
        }
    });
    (client, server)
}

/// 生成模拟 WebUI 的按钮。
fn button(scope: &str, id: &str, color: &str, label: &str) -> Value {
    json!({"command":"output","spec":{"type":"buttons","scope":format!("#pywebio-scope-{scope}"),
        "callback_id":id,"buttons":[{"color":color,"label":label,"value":0}]}})
}

/// 生成当前选中实例的状态指示器。
fn header(color: &str) -> Value {
    json!({"command":"output","spec":{"scope":"#pywebio-scope-header_status","data":{"contents":[
        {"type":"html","content":format!("<div class='spinner-{shape} text-{color}'>",shape=if color=="success" {"grow"} else {"border"})}]}}})
}

/// 生成调度回调。
fn callback(id: &str) -> Value {
    json!({"event":"callback","task_id":id,"data":0})
}

/// 模拟实例列表和初始化完成信号。
fn catalog() -> Vec<Value> {
    let mut ready = button("aside", "manage", "aside", "管理");
    ready["spec"]["style"] = json!("--aside-AddAlas--");
    vec![
        json!({"command":"output","spec":{"type":"custom_widget","scope":"#pywebio-scope-alas-instance-0","data":{"contents":[button("alas-instance-0","first","aside","alpha")["spec"]]}}}),
        button("alas-instance-1", "second", "aside", "乙"),
        ready,
        json!({"command":"run_script","task_id":"visibility","spec":{"eval":true,"code":"document.visibilityState"}}),
        json!({"event":"js_yield","task_id":"visibility","data":"hidden"}),
    ]
}

/// 模拟实例切换，目标确认前的按钮属于旧页面。
fn selected(name: &str) -> Vec<Value> {
    let mut frames = catalog();
    frames.extend([
        callback("second"),
        button("scheduler_btn","stale","on","启动"),
        json!({"command":"run_script","spec":{"code":"localStorage.setItem(key, value)","args":{"key":"aside","value":name}}}),
    ]);
    frames
}

/// 仅首次精确的密码请求可读取凭据。
#[tokio::test]
async fn discover_exact_login() {
    let mut frames = vec![
        json!({"command":"run_script","task_id":"script","spec":{"eval":true,"code":"localStorage.getItem(key);","args":{"key":"password"}}}),
        json!({"event":"js_yield","task_id":"script","data":null}),
        json!({"command":"run_script","task_id":"auth","spec":{"eval":true,"code":"localStorage.getItem(key)","args":{"key":"password"}}}),
        json!({"event":"js_yield","task_id":"auth","data":"secret"}),
    ];
    frames.extend(catalog());
    let (client, server) = serve(frames).await;
    assert_eq!(
        client.open().await.unwrap().catalog().await.unwrap(),
        [
            ("alpha".into(), "first".into()),
            ("乙".into(), "second".into())
        ]
    );
    server.await.unwrap();
}

/// 首个实例复用目录连接，第二个实例必须使用新连接下重新获取的回调。
#[tokio::test]
async fn scan_preserves_order_and_uses_each_sessions_own_buttons() {
    let mut first = catalog();
    first.extend([
        callback("first"),
        json!({"command":"run_script","spec":{"code":"localStorage.setItem(key, value)","args":{"key":"aside","value":"alpha"}}}),
        header("secondary"),
        button("scheduler_btn", "start", "on", "启动"),
    ]);
    let mut second = catalog();
    second[1] = button("alas-instance-1", "new-id", "aside", "乙");
    second.extend([callback("new-id"), json!({"command":"close_session"})]);
    let (client, server) = serve_sessions(vec![first, second]).await;
    let results = client.scan().await.unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].name, "alpha");
    assert_eq!(results[0].status, Status::Idle);
    assert_eq!(results[1].name, "乙");
    assert_eq!(results[1].status, Status::Unknown);
    server.await.unwrap();
}

/// 避免读取其他实例和任务按钮的状态。
#[tokio::test]
async fn status_reads_current_task() {
    let mut frames = selected("乙");
    frames.extend([
        button("overview-task_Main","other","on","启动"),
        running_header(), button("scheduler_btn","stop","off","停止"),
        json!({"command":"output_ctl","spec":{"container":"#pywebio-scope-running_tasks","set_scope":"pywebio-scope-overview-task_Main"}}),
    ]);
    let (client, server) = serve(frames).await;
    assert_eq!(
        client.status("乙").await.unwrap(),
        Instance {
            name: "乙".into(),
            status: Status::Running,
            task: Some("Main".into())
        }
    );
    server.await.unwrap();
}

/// 未确认目标时禁止控制。
#[tokio::test]
async fn wrong_instance_cannot_start() {
    let mut frames = selected("alpha");
    frames.push(button("scheduler_btn", "start", "on", "启动"));
    let (client, server) = serve(frames).await;
    assert!(client.control("乙", Action::Start).await.is_err());
    server.await.unwrap();
}

/// 错误和更新指示优先于启动按钮。
#[tokio::test]
async fn header_overrides_start_button() {
    for (color, expected) in [("warning", Status::Error), ("success", Status::Updating)] {
        let mut frames = selected("乙");
        frames.extend([
            header(color),
            button("scheduler_btn", "start", "on", "启动"),
        ]);
        let (client, server) = serve(frames).await;
        assert_eq!(client.status("乙").await.unwrap().status, expected);
        server.await.unwrap();
    }
}

/// 重启必须等待正常停止信号并使用新按钮。
#[tokio::test]
async fn restart_after_confirmed_stop() {
    let mut frames = selected("乙");
    frames.extend([
        running_header(),
        button("scheduler_btn", "stop", "off", "停止"),
        callback("stop"),
        button("scheduler_btn", "start", "on", "启动"),
        header("secondary"),
        callback("start"),
        button("scheduler_btn", "new", "off", "停止"),
        running_header(),
    ]);
    let (client, server) = serve(frames).await;
    assert_eq!(
        client.control("乙", Action::Restart).await.unwrap().status,
        Status::Running
    );
    server.await.unwrap();
}

/// 断线或崩溃时禁止重试和启动。
#[tokio::test]
async fn restart_fails_without_confirmed_stop() {
    let mut frames = selected("乙");
    frames.extend([
        running_header(),
        button("scheduler_btn", "stop", "off", "停止"),
        callback("stop"),
        button("scheduler_btn", "start", "on", "启动"),
        header("warning"),
    ]);
    let (client, server) = serve(frames).await;
    assert!(client.control("乙", Action::Restart).await.is_err());
    server.await.unwrap();
}

/// 同一状态再次启动或停止时禁止重复发送回调。
#[tokio::test]
async fn idempotent_controls() {
    for (action, color, status) in [
        (Action::Stop, "on", Status::Idle),
        (Action::Start, "off", Status::Running),
    ] {
        let mut frames = selected("乙");
        frames.push(if status == Status::Idle {
            header("secondary")
        } else {
            running_header()
        });
        frames.push(button("scheduler_btn", "switch", color, "按钮"));
        let (client, server) = serve(frames).await;
        assert_eq!(client.control("乙", action).await.unwrap().status, status);
        server.await.unwrap();
    }
}

/// 拒绝非根地址及可能泄露凭据的地址。
#[test]
fn invalid_addresses_rejected() {
    for url in [
        "ws://host",
        "http://host:0",
        "https://user:password@host",
        "http://host/app",
        "http://host/?x=1",
        "https://host/#anchor",
    ] {
        assert!(Alas::new(url, "").is_err());
    }
}

/// 未知按钮和没有正常停止标记的启动按钮都不可控制。
#[tokio::test]
async fn unconfirmed_is_not_idle() {
    for color in ["unknown", "on"] {
        let mut frames = selected("乙");
        frames.extend([
            button("scheduler_btn", "start", color, "启动"),
            header("dark"),
        ]);
        let (client, server) = serve(frames).await;
        assert!(client.control("乙", Action::Start).await.is_err());
        server.await.unwrap();
    }
}

/// 拒绝密码提示及重复的密码读取，过滤远端错误内容。
#[tokio::test]
async fn no_password_resubmission() {
    let auth = json!({"command":"run_script","task_id":"auth","spec":{"eval":true,"code":"localStorage.getItem(key)","args":{"key":"password"}}});
    for final_frame in [
        auth.clone(),
        json!({"command":"input_group","spec":{"inputs":[{"type":"password"}],"label":"secret"}}),
    ] {
        let (client, server) = serve(vec![
            auth.clone(),
            json!({"event":"js_yield","task_id":"auth","data":"secret"}),
            final_frame,
        ])
        .await;
        let error = client.scan().await.unwrap_err().to_string();
        assert!(!error.contains("secret"));
        server.await.unwrap();
    }
}

/// 控制请求发出后断开，禁止自动重发。
#[tokio::test]
async fn uncertain_stop_is_not_replayed() {
    let mut frames = selected("乙");
    frames.extend([
        running_header(),
        button("scheduler_btn", "stop", "off", "停止"),
        callback("stop"),
        json!({"command":"close_session","spec":{}}),
    ]);
    let (client, server) = serve(frames).await;
    assert!(client.control("乙", Action::Restart).await.is_err());
    server.await.unwrap();
}

/// 正常运行和更新使用不同的加载指示器。
fn running_header() -> Value {
    json!({"command":"output","spec":{"scope":"#pywebio-scope-header_status","data":{"contents":[
         {"type":"html","content":"<div class=\"spinner-border text-success\" role=\"status\">"}]}}})
}

/// 陌生状态不推断为空闲。
#[tokio::test]
async fn unknown_header_is_not_idle() {
    let mut frames = selected("乙");
    frames.extend([
        header("dark"),
        button("scheduler_btn", "start", "on", "启动"),
    ]);
    let (client, server) = serve(frames).await;
    assert_eq!(client.status("乙").await.unwrap().status, Status::Unknown);
    server.await.unwrap();
}

/// 空闲实例重启时直接启动，使用本次会话的按钮。
#[tokio::test]
async fn restart_idle_starts_once() {
    let mut frames = selected("乙");
    frames.extend([
        header("secondary"),
        button("scheduler_btn", "start", "on", "启动"),
        callback("start"),
        running_header(),
        button("scheduler_btn", "stop", "off", "停止"),
    ]);
    let (client, server) = serve(frames).await;
    assert_eq!(
        client.control("乙", Action::Restart).await.unwrap().status,
        Status::Running
    );
    server.await.unwrap();
}

/// 空闲按钮单独出现无法证明正常停止。
#[tokio::test]
async fn switch_alone_cannot_restart() {
    let mut frames = selected("乙");
    frames.extend([
        running_header(),
        button("scheduler_btn", "stop", "off", "停止"),
        callback("stop"),
        button("scheduler_btn", "start", "on", "启动"),
        json!({"command":"close_session","spec":{}}),
    ]);
    let (client, server) = serve(frames).await;
    assert!(client.control("乙", Action::Restart).await.is_err());
    server.await.unwrap();
}

/// 已确认异常停止时，启动和重启仅发送一次启动回调。
#[tokio::test]
async fn restart_or_start_after_warning() {
    for action in [Action::Start, Action::Restart] {
        let mut frames = selected("乙");
        frames.extend([
            header("warning"),
            button("scheduler_btn", "start", "on", "启动"),
            callback("start"),
            running_header(),
            button("scheduler_btn", "stop", "off", "停止"),
        ]);
        let (client, server) = serve(frames).await;
        assert_eq!(
            client.control("乙", action).await.unwrap().status,
            Status::Running
        );
        server.await.unwrap();
    }
}

/// 停止已异常退出的实例只读取状态，保留异常标记。
#[tokio::test]
async fn stop_after_warning_preserves_error() {
    let mut frames = selected("乙");
    frames.extend([
        header("warning"),
        button("scheduler_btn", "start", "on", "启动"),
    ]);
    let (client, server) = serve(frames).await;
    assert_eq!(
        client.control("乙", Action::Stop).await.unwrap().status,
        Status::Error
    );
    server.await.unwrap();
}

/// 错误状态下的启动回调必须来自唯一有效的启动按钮。
#[tokio::test]
async fn inconsistent_warning_blocks_controls() {
    let mut disabled = button("scheduler_btn", "disabled", "on", "启动");
    disabled["spec"]["buttons"][0]["disabled"] = json!(true);
    let mut multiple = button("scheduler_btn", "multiple", "on", "启动");
    multiple["spec"]["buttons"]
        .as_array_mut()
        .unwrap()
        .push(json!({"color":"off","value":0}));
    for invalid in [
        button("scheduler_btn", "stop", "off", "停止"),
        disabled,
        multiple,
    ] {
        for action in [Action::Start, Action::Restart] {
            let mut frames = selected("乙");
            frames.extend([header("warning"), invalid.clone()]);
            let (client, server) = serve(frames).await;
            assert!(client.control("乙", action).await.is_err());
            server.await.unwrap();
        }
    }
}

/// 忽略无关控件的混合类型和空值，仍可读取实例列表。
#[tokio::test]
async fn ignore_unrelated_payload_shapes() {
    let mut frames = vec![
        json!({"command":"run_script","spec":{"args":{"key":"theme","value":42}}}),
        json!({"command":"run_script","spec":{"args":{"key":"state","value":{"flag":true}}}}),
        json!({"command":"output","spec":{"scope":"#pywebio-scope-other","data":null,"style":null}}),
        json!({"command":"output","spec":{"scope":"#pywebio-scope-menu","data":[1,2],"buttons":[{"label":"子菜单","value":"Settings"}]}}),
        json!({"command":"output_ctl","spec":{"container":null,"set_scope":null}}),
        json!({"command":"run_script","task_id":"other","spec":{"args":null,"code":"unknown","eval":true}}),
        json!({"event":"js_yield","task_id":"other","data":null}),
        json!({"command":"noop","spec":null}),
    ];
    frames.extend(catalog());
    let (client, server) = serve(frames).await;
    assert_eq!(
        client.open().await.unwrap().catalog().await.unwrap(),
        [
            ("alpha".into(), "first".into()),
            ("乙".into(), "second".into())
        ]
    );
    server.await.unwrap();
}
