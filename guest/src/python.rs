use pyo3::exceptions::{PyBufferError, PyKeyError, PyTimeoutError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyAny, PyBytes, PyDict, PyList, PyTuple};
use pyo3::wrap_pyfunction;
use serde_json::{json, Value};

use crate::{
    interpreter,
    util::{b64, tail_chars, truncate_chars, OUTPUT},
};

pub struct Session {
    scope: Py<PyDict>,
}

#[pyclass]
struct Capture {
    value: String,
    stderr: bool,
}

#[pymethods]
impl Capture {
    fn write(&mut self, text: &str) -> PyResult<usize> {
        if self.value.len() + text.len() > OUTPUT {
            return Err(PyBufferError::new_err("cell output exceeds 64 KiB"));
        }
        self.value.push_str(text);
        interpreter::output(self.stderr, text);
        Ok(text.chars().count())
    }

    fn flush(&self) {}

    fn isatty(&self) -> bool {
        false
    }

    fn getvalue(&self) -> String {
        self.value.clone()
    }
}

#[pyfunction]
fn deadline(_signum: &Bound<'_, PyAny>, _frame: &Bound<'_, PyAny>) -> PyResult<()> {
    // 与原来 SIGALRM 语义一致：阻塞中的标准库调用被打断，最后表现为 TimeoutError。
    Err(PyTimeoutError::new_err("cell deadline exceeded"))
}

pub fn new_session() -> Result<Session, String> {
    // 每个解释器子进程只初始化一次。嵌入模式不能依赖宿主 locale 或 PYTHONUTF8。
    // 在首次 attach 前用 CPython 的初始化函数填满配置，再显式启用 UTF-8。
    // 仅在嵌入式 Python 启动期间指定私有标准库。不能将 PYTHONHOME 泄漏给
    // 用户通过 Bash、子进程等启动的不同版本的镜像 Python。
    let imported = std::path::Path::new("/.opensandbox/launch.json").is_file();
    let home = std::env::var_os("PYTHONHOME");
    if imported {
        std::env::set_var("PYTHONHOME", "/.opensandbox");
    }
    unsafe {
        use pyo3::ffi;
        let mut config = std::mem::MaybeUninit::uninit();
        ffi::PyPreConfig_InitPythonConfig(config.as_mut_ptr());
        let mut config = config.assume_init();
        config.utf8_mode = 1;
        if ffi::PyStatus_Exception(ffi::Py_PreInitialize(&config)) != 0 {
            return Err("CPython UTF-8 preinitialization failed".into());
        }
    }
    Python::attach(|py| {
        if imported {
            let environ = py
                .import("os")
                .and_then(|os| os.getattr("environ"))
                .map_err(|e| e.to_string())?;
            match home {
                Some(value) => environ.set_item("PYTHONHOME", value),
                None => environ.del_item("PYTHONHOME"),
            }
            .map_err(|e| e.to_string())?;
        }
        let scope = PyDict::new(py);
        scope
            .set_item("__name__", "__main__")
            .map_err(|err| err.to_string())?;
        // 只在解释器启动后加入工作盘，支持离线 vendoring，重启上下文无需重新安装依赖。
        py.import("sys")
            .and_then(|sys| sys.getattr("path"))
            .and_then(|paths| paths.call_method1("append", ("/home/user",)))
            .map_err(|e| e.to_string())?;
        let display = wrap_pyfunction!(display, py).map_err(|e| e.to_string())?;
        scope
            .set_item("display", display)
            .map_err(|e| e.to_string())?;
        Ok(Session {
            scope: scope.unbind(),
        })
    })
}

fn error_event(py: Python<'_>, err: &PyErr) -> Value {
    let name = err
        .value(py)
        .get_type()
        .qualname()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "Exception".to_string());
    let message = err
        .value(py)
        .str()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    let frames = err
        .traceback(py)
        .and_then(|value| value.format().ok())
        .unwrap_or_default();
    // PyO3 只格式化栈帧。先限制消息长度，再保留堆栈末尾，避免长消息挤掉异常类型。
    let message = truncate_chars(&message, 1024);
    let summary = if message.is_empty() {
        name.clone()
    } else {
        format!("{name}: {message}")
    };
    let traceback = if frames.is_empty() {
        summary
    } else {
        format!("{}\n{summary}", frames.trim_end())
    };
    json!({
        "type": "error",
        "name": name,
        "value": message,
        "traceback": tail_chars(&traceback, 4096),
    })
}

fn rich(value: &Bound<'_, PyAny>, main: bool) -> PyResult<Value> {
    let text = value.repr()?.to_string_lossy().into_owned();
    if text.len() > OUTPUT {
        return Err(PyBufferError::new_err("cell result exceeds 64 KiB"));
    }
    let mut result = json!({"type":"result","text":text,"is_main_result":main});
    if value.is_instance_of::<PyDict>()
        || value.is_instance_of::<PyList>()
        || value.is_instance_of::<PyTuple>()
    {
        if let Ok(data) = value.py().import("json")?.call_method1("dumps", (value,)) {
            if let Ok(v) = serde_json::from_str::<Value>(&data.extract::<String>()?) {
                result["json"] = v;
            }
        }
    } else {
        // 识别 IPython 的富展示协议，图片字节按 E2B Result 要求转成 base64。
        for format in [
            "json", "html", "markdown", "svg", "latex", "png", "jpeg", "pdf",
        ] {
            let name = format!("_repr_{format}_");
            if let Ok(method) = value.getattr(name.as_str()) {
                let data = method.call0()?;
                // IPython 允许返回 (内容, 元数据)，E2B 只消费内容。
                let data = match data.cast::<PyTuple>() {
                    Ok(pair) if pair.len() == 2 => pair.get_item(0)?,
                    _ => data,
                };
                if data.is_none() {
                    continue;
                }
                if format == "json" {
                    let encoded = value.py().import("json")?.call_method1("dumps", (&data,))?;
                    if let Ok(v) = serde_json::from_str::<Value>(&encoded.extract::<String>()?) {
                        result["json"] = v;
                    }
                } else if let Ok(bytes) = data.cast::<PyBytes>() {
                    result[format] = json!(b64(bytes.as_bytes()));
                } else if let Ok(text) = data.extract::<String>() {
                    result[format] = json!(text);
                }
            }
        }
    }
    Ok(result)
}

#[pyfunction]
fn display(value: &Bound<'_, PyAny>) -> PyResult<()> {
    interpreter::result(rich(value, false)?);
    Ok(())
}

fn exec_cell(
    py: Python<'_>,
    code: &str,
    scope: &Bound<'_, PyDict>,
    result: &mut Option<Value>,
) -> PyResult<()> {
    if code.as_bytes().contains(&0) {
        return Err(PyValueError::new_err("code contains NUL"));
    }
    let ast = py.import("ast")?;
    let tree = ast.call_method1("parse", (code, "<cell>"))?;
    let body = tree.getattr("body")?.cast_into::<PyList>()?;
    let expression_type = ast.getattr("Expr")?;
    let mut last: Option<Py<PyAny>> = None;

    // 与 Python 执行器一致：最后一条表达式单独 eval，其余语句共享同一作用域。
    if !body.is_empty() {
        let candidate = body.get_item(body.len() - 1)?;
        if candidate.is_instance(&expression_type)? {
            last = Some(candidate.getattr("value")?.unbind());
            body.del_item(body.len() - 1)?;
        }
    }

    let builtins = py.import("builtins")?;
    let program = builtins.call_method1("compile", (tree, "<cell>", "exec"))?;
    builtins.call_method1("exec", (program, scope))?;

    if let Some(value) = last {
        let expression = ast.call_method1("Expression", (value.bind(py),))?;
        let program = builtins.call_method1("compile", (expression, "<cell>", "eval"))?;
        let value = builtins.call_method1("eval", (program, scope))?;
        if !value.is_none() {
            *result = Some(rich(&value, true)?);
        }
    }
    Ok(())
}

pub fn execute(session: &mut Session, code: &str, seconds: f64, env: &[(String, String)]) {
    Python::attach(|py| match run(py, session, code, seconds, env) {
        Ok(Some(result)) => interpreter::result(result),
        Ok(None) => {}
        Err(err) => interpreter::event(error_event(py, &err)),
    })
}

fn run(
    py: Python<'_>,
    session: &Session,
    code: &str,
    seconds: f64,
    env: &[(String, String)],
) -> PyResult<Option<Value>> {
    let scope = session.scope.bind(py);
    let sys = py.import("sys")?;
    let old_out = sys.getattr("stdout")?;
    let old_err = sys.getattr("stderr")?;
    let environ = py.import("os")?.getattr("environ")?;
    let signal = py.import("signal")?;
    let alarm = signal.getattr("SIGALRM")?;
    let real = signal.getattr("ITIMER_REAL")?;
    let set_timer = signal.getattr("setitimer")?;
    let set_handler = signal.getattr("signal")?;
    let mut saved = Vec::new();
    let mut old_handler = None;
    let mut result = None;
    let outcome = (|| -> PyResult<()> {
        for (stream, stderr) in [("stdout", false), ("stderr", true)] {
            sys.setattr(
                stream,
                Py::new(
                    py,
                    Capture {
                        value: String::new(),
                        stderr,
                    },
                )?,
            )?;
        }
        for (key, value) in env {
            let old = match environ.get_item(key.as_str()) {
                Ok(value) => Some(value),
                Err(e) if e.is_instance_of::<PyKeyError>(py) => None,
                Err(e) => return Err(e),
            };
            saved.push((key, old));
            environ.set_item(key.as_str(), value.as_str())?;
        }
        let handler = wrap_pyfunction!(deadline, py)?;
        old_handler = Some(set_handler.call1((&alarm, handler))?);
        set_timer.call1((&real, seconds))?;
        interpreter::event(json!({"type":"ready"}));
        exec_cell(py, code, scope, &mut result)
    })();
    // 保存调用前的对象引用，用户代码替换模块属性或抛出异常也需要恢复本轮的临时配置。
    if let Some(handler) = old_handler {
        let _ = set_timer.call1((real, 0.0));
        let _ = set_handler.call1((alarm, handler));
    }
    for (key, old) in saved {
        match old {
            Some(value) => {
                let _ = environ.set_item(key.as_str(), value);
            }
            None => {
                let _ = environ.del_item(key.as_str());
            }
        }
    }
    let _ = sys.setattr("stdout", old_out);
    let _ = sys.setattr("stderr", old_err);
    outcome.map(|_| result)
}
