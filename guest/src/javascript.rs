use std::{
    cell::Cell,
    future::Future,
    io::Write,
    process::{Command, Stdio},
    task::{Context as PollContext, Poll, Waker},
    time::{Duration, Instant},
};

use boa_engine::{
    builtins::promise::PromiseState, js_string, object::ObjectInitializer, property::Attribute,
    Context, JsNativeError, JsResult, JsString, JsValue, Module, NativeFunction, Script, Source,
};
use serde_json::{json, Value};

use crate::{
    interpreter,
    util::{truncate_chars, OUTPUT},
};

pub struct Session {
    context: Context,
}

thread_local! {
    static STDOUT: Cell<usize> = const { Cell::new(0) };
    static STDERR: Cell<usize> = const { Cell::new(0) };
}

fn emit(stderr: bool, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut parts = Vec::with_capacity(args.len());
    for arg in args {
        let text = arg
            .to_string(context)
            .map(|value| value.to_std_string_escaped())
            .unwrap_or_else(|_| arg.display().to_string());
        parts.push(text);
    }
    let mut text = parts.join(" ");
    text.push('\n');
    let target = if stderr { &STDERR } else { &STDOUT };
    let size = target.get() + text.len();
    if size > OUTPUT {
        return Err(JsNativeError::typ()
            .with_message("cell output exceeds 64 KiB")
            .into());
    }
    target.set(size);
    interpreter::output(stderr, &text);
    Ok(JsValue::undefined())
}

fn js_log(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    emit(false, args, context)
}

fn js_error(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    emit(true, args, context)
}

pub fn new_session() -> Result<Session, String> {
    let mut context = Context::default();
    let mut console = ObjectInitializer::new(&mut context);
    for (name, function) in [
        (
            "log",
            js_log as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
        ),
        ("info", js_log),
        ("debug", js_log),
        ("error", js_error),
        ("warn", js_error),
    ] {
        console.function(
            NativeFunction::from_fn_ptr(function),
            JsString::from(name),
            1,
        );
    }
    let console = console.build();
    context
        .register_global_property(js_string!("console"), console, Attribute::all())
        .map_err(|err| err.to_string())?;
    Ok(Session { context })
}

fn error_name(error: &boa_engine::JsError) -> String {
    let text = error.to_string();
    text.split(':')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Error")
        .to_string()
}

// 只把源码送入沙箱已有的 Node 22 内置类型擦除器。源码走 stdin，不拼接命令，也不让 Node 执行用户脚本。
fn strip_types(code: &str) -> Result<Vec<u8>, Value> {
    let transform = r#"const { stripTypeScriptTypes } = require('node:module');
        process.stdout.write(stripTypeScriptTypes(require('node:fs').readFileSync(0,'utf8')))"#;
    let unavailable = |_| interpreter::error("TypeScriptError", "TypeScript compiler unavailable");
    let mut child = Command::new("/usr/bin/node")
        .args(["--no-warnings", "-e", transform])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(unavailable)?;
    let _ = child.stdin.take().unwrap().write_all(code.as_bytes());
    let output = child.wait_with_output().map_err(unavailable)?;
    if !output.status.success() {
        return Err(interpreter::error(
            "SyntaxError",
            &truncate_chars(&String::from_utf8_lossy(&output.stderr), 1024),
        ));
    }
    Ok(output.stdout)
}

fn js_error_event(error: boa_engine::JsError) -> Value {
    let text = error.to_string();
    let name = if text.contains("cell output exceeds") {
        "BufferError".into()
    } else {
        error_name(&error)
    };
    json!({"type":"error","name":truncate_chars(&name,128),"value":truncate_chars(&text,1024),"traceback":truncate_chars(&text,4096)})
}

fn evaluate(context: &mut Context, code: &[u8], end: Instant) -> Result<JsValue, Value> {
    // 普通脚本沿用持久作用域。顶层 await 和静态 import 按 ESM 解析，模块绑定只在本单元有效。
    let source = || Source::from_bytes(code).with_path(std::path::Path::new("cell.mjs"));
    let script = match Script::parse(source(), None, context) {
        Ok(script) => script,
        Err(err) => {
            let module = Module::parse(source(), None, context).map_err(|_| js_error_event(err))?;
            return Ok(module.load_link_evaluate(context).into());
        }
    };
    {
        let mut future = std::pin::pin!(script.evaluate_async_with_budget(context, 8192));
        let mut task = PollContext::from_waker(Waker::noop());
        while Instant::now() < end && !interpreter::interrupted() {
            if let Poll::Ready(value) = future.as_mut().poll(&mut task) {
                return value.map_err(js_error_event);
            }
        }
    }
    // 丢弃被取消的 Boa 调用栈，保留原 Realm 和字符串表中的变量、闭包及对象身份。
    let realm = context.realm().clone();
    let interner = std::mem::take(context.interner_mut());
    *context = Context::default();
    *context.interner_mut() = interner;
    context.enter_realm(realm);
    Err(interpreter::error("TimeoutError", "cell deadline exceeded"))
}

fn run(
    session: &mut Session,
    code: &str,
    seconds: f64,
    typescript: bool,
) -> Result<Option<Value>, Value> {
    STDOUT.set(0);
    STDERR.set(0);
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let compiled;
    let source = if typescript {
        compiled = strip_types(code)?;
        &compiled[..]
    } else {
        code.as_bytes()
    };
    let context = &mut session.context;
    context.runtime_limits_mut().set_recursion_limit(256);
    let value = evaluate(context, source, end)?;
    context.run_jobs().map_err(js_error_event)?;
    // 只读取当前任务队列可兑现的 Promise，避免把挂起对象误报为成功结果。
    let value = match value.as_promise().map(|promise| promise.state()) {
        Some(PromiseState::Fulfilled(result)) => result,
        Some(PromiseState::Rejected(reason)) => {
            return Err(js_error_event(boa_engine::JsError::from_opaque(reason)));
        }
        Some(PromiseState::Pending) => {
            return Err(interpreter::error(
                "PendingPromise",
                "promise did not settle",
            ));
        }
        None => value,
    };
    if value.is_undefined() {
        return Ok(None);
    }
    let mut text = value
        .to_string(context)
        .map(|text| text.to_std_string_escaped())
        .unwrap_or_else(|_| value.display().to_string());
    let mut result = json!({"type":"result","is_main_result":true});
    if value.is_object() && !value.is_callable() {
        if let Ok(Some(data)) = value.to_json(context) {
            if text == "[object Object]" {
                text = data.to_string();
            }
            result["json"] = data;
        }
    }
    result["text"] = json!(text);
    Ok(Some(result))
}

pub fn execute(session: &mut Session, code: &str, seconds: f64, typescript: bool) {
    match run(session, code, seconds, typescript) {
        Ok(Some(result)) => interpreter::result(result),
        Ok(None) => {}
        Err(error) => interpreter::event(error),
    }
}
