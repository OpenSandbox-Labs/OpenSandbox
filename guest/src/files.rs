use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::util::{b64, str_field, u64_field, unb64, FILE};

const HOME: &str = "/home/user";
const MAX_PARTS: usize = 64;
const MAX_LIST: usize = 256;
const MAX_DEPTH: u64 = 8;

static TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, PartialEq)]
enum Root {
    Home,
    Mount(String),
}

impl Root {
    fn path(&self) -> String {
        match self {
            Root::Home => HOME.to_string(),
            Root::Mount(name) => format!("/mnt/{name}"),
        }
    }
}

struct PathSpec {
    root: Root,
    parts: Vec<String>,
    display: String,
}

impl PathSpec {
    fn is_root(&self) -> bool {
        self.parts.is_empty()
    }

    fn name(&self) -> String {
        self.parts.last().cloned().unwrap_or_else(|| {
            self.root
                .path()
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string()
        })
    }
}

struct Dir {
    fd: RawFd,
}

impl Drop for Dir {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}

fn errno_code(err: i32) -> i32 {
    match err {
        libc::ENOENT => 404,
        libc::EEXIST => 409,
        libc::ENOSPC | libc::EDQUOT => 507,
        libc::EINVAL | libc::ENAMETOOLONG => 400,
        _ => 403,
    }
}

fn last_errno() -> i32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

fn parse_path(input: &str) -> Result<PathSpec, i32> {
    if input.as_bytes().contains(&0) {
        return Err(400);
    }
    let absolute = input.starts_with('/');
    let parts: Vec<&str> = input
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.contains(&"..") || parts.len() > MAX_PARTS {
        return Err(403);
    }

    let (root, rest) = if absolute {
        if parts.starts_with(&["home", "user"]) {
            (Root::Home, &parts[2..])
        } else if parts.first() == Some(&"mnt") && parts.len() >= 2 {
            let name = parts[1].to_string();
            if name.len() > 255 {
                return Err(400);
            }
            (Root::Mount(name), &parts[2..])
        } else {
            return Err(403);
        }
    } else {
        (Root::Home, &parts[..])
    };

    let parts: Vec<String> = rest.iter().map(|p| (*p).to_string()).collect();
    let mut display = root.path();
    for part in &parts {
        display.push('/');
        display.push_str(part);
    }
    Ok(PathSpec {
        root,
        parts,
        display,
    })
}

fn c_path(path: &str) -> Result<CString, i32> {
    CString::new(path).map_err(|_| 400)
}

fn open_root(root: &Root) -> Result<Dir, i32> {
    let path = c_path(&root.path())?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(errno_code(last_errno()));
    }
    Ok(Dir { fd })
}

fn open_dir_at(parent: &Dir, name: &[u8]) -> Result<Dir, i32> {
    let name = CString::new(name).map_err(|_| 400)?;
    let mut before: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            parent.fd,
            name.as_ptr(),
            &mut before,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } < 0
    {
        return Err(errno_code(last_errno()));
    }
    if before.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(403);
    }
    let fd = unsafe {
        libc::openat(
            parent.fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(errno_code(last_errno()));
    }
    let mut after: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut after) } < 0
        || after.st_dev != before.st_dev
        || after.st_ino != before.st_ino
    {
        unsafe {
            libc::close(fd);
        }
        return Err(403);
    }
    Ok(Dir { fd })
}

fn open_parent(spec: &PathSpec, create: bool) -> Result<Dir, i32> {
    let mut dir = open_root(&spec.root)?;
    let parents = spec.parts.len().saturating_sub(1);
    for part in spec.parts.iter().take(parents) {
        if create {
            let name = CString::new(part.as_str()).map_err(|_| 400)?;
            if unsafe { libc::mkdirat(dir.fd, name.as_ptr(), 0o755) } < 0 {
                let err = last_errno();
                if err != libc::EEXIST {
                    return Err(errno_code(err));
                }
            }
        }
        dir = open_dir_at(&dir, part.as_bytes())?;
    }
    Ok(dir)
}

fn stat_at(dir: &Dir, name: &[u8]) -> Result<libc::stat, i32> {
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    let result = if name == b"." {
        unsafe { libc::fstat(dir.fd, &mut info) }
    } else {
        let name = CString::new(name).map_err(|_| 400)?;
        unsafe { libc::fstatat(dir.fd, name.as_ptr(), &mut info, libc::AT_SYMLINK_NOFOLLOW) }
    };
    if result < 0 {
        Err(errno_code(last_errno()))
    } else {
        Ok(info)
    }
}

fn filemode(mode: libc::mode_t) -> String {
    let kind = match mode & libc::S_IFMT {
        libc::S_IFDIR => 'd',
        libc::S_IFLNK => 'l',
        libc::S_IFCHR => 'c',
        libc::S_IFBLK => 'b',
        libc::S_IFSOCK => 's',
        libc::S_IFIFO => 'p',
        _ => '-',
    };
    let mut out = String::with_capacity(10);
    out.push(kind);
    for (shift, special, special_bit) in [
        (6, 's', libc::S_ISUID),
        (3, 's', libc::S_ISGID),
        (0, 't', libc::S_ISVTX),
    ] {
        out.push(if mode & (0o4 << shift) != 0 { 'r' } else { '-' });
        out.push(if mode & (0o2 << shift) != 0 { 'w' } else { '-' });
        let execute = mode & (0o1 << shift) != 0;
        let marked = mode & special_bit != 0;
        if execute && marked {
            out.push(special);
        } else if marked {
            out.push(special.to_ascii_uppercase());
        } else {
            out.push(if execute { 'x' } else { '-' });
        }
    }
    out
}

fn format_time(seconds: i64, nanos: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let time = seconds as libc::time_t;
    if unsafe { libc::gmtime_r(&time, &mut tm) }.is_null() {
        return "1970-01-01T00:00:00Z".to_string();
    }
    let mut base = [0i8; 32];
    let format = b"%Y-%m-%dT%H:%M:%S\0";
    let written =
        unsafe { libc::strftime(base.as_mut_ptr(), base.len(), format.as_ptr().cast(), &tm) };
    if written == 0 {
        return "1970-01-01T00:00:00Z".to_string();
    }
    let mut text = unsafe { std::ffi::CStr::from_ptr(base.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let micros = (nanos.max(0) / 1000).min(999_999);
    if micros > 0 {
        let fraction = format!("{micros:06}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
    text.push('Z');
    text
}

fn entry(display: &str, name: &str, info: &libc::stat) -> Value {
    let kind = if info.st_mode & libc::S_IFMT == libc::S_IFLNK {
        3
    } else if info.st_mode & libc::S_IFMT == libc::S_IFDIR {
        2
    } else {
        1
    };
    json!({
        "path": display,
        "name": name,
        "type": kind,
        "size": info.st_size.to_string(),
        "mode": info.st_mode & 0o7777,
        "permissions": filemode(info.st_mode),
        "owner": "user",
        "group": "user",
        "modifiedTime": format_time(info.st_mtime, info.st_mtime_nsec),
    })
}

// 只读取链接自身的目标文本，不能为展示元信息而跟随链接打开目标。
fn describe(
    dir: &Dir,
    raw: &[u8],
    display: &str,
    name: &str,
    info: &libc::stat,
) -> Result<Value, i32> {
    let mut item = entry(display, name, info);
    if info.st_mode & libc::S_IFMT == libc::S_IFLNK {
        let key = CString::new(raw).map_err(|_| 400)?;
        let mut buf = [0u8; libc::PATH_MAX as usize];
        let n =
            unsafe { libc::readlinkat(dir.fd, key.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            return Err(errno_code(last_errno()));
        }
        item["isSymlink"] = json!(true);
        item["symlinkTarget"] = json!(String::from_utf8_lossy(&buf[..n as usize]));
    }
    Ok(item)
}

fn read_names(fd: RawFd) -> Result<Vec<Vec<u8>>, i32> {
    let duplicate = unsafe { libc::dup(fd) };
    if duplicate < 0 {
        return Err(errno_code(last_errno()));
    }
    let dir = unsafe { libc::fdopendir(duplicate) };
    if dir.is_null() {
        let err = last_errno();
        unsafe {
            libc::close(duplicate);
        }
        return Err(errno_code(err));
    }
    let mut names = Vec::new();
    loop {
        unsafe {
            *libc::__errno_location() = 0;
        }
        let item = unsafe { libc::readdir(dir) };
        if item.is_null() {
            break;
        }
        let raw = unsafe { std::ffi::CStr::from_ptr((*item).d_name.as_ptr()) }.to_bytes();
        if raw != b"." && raw != b".." {
            names.push(raw.to_vec());
        }
    }
    let err = last_errno();
    unsafe {
        libc::closedir(dir);
    }
    if err != 0 {
        return Err(errno_code(err));
    }
    names.sort();
    Ok(names)
}

fn list_rec(
    dir: &Dir,
    display: &str,
    depth: u64,
    out: &mut Vec<Value>,
    watch: bool,
) -> Result<(), i32> {
    for raw in read_names(dir.fd)? {
        if out.len() >= MAX_LIST {
            return Err(413);
        }
        let info = stat_at(dir, &raw)?;
        let name = String::from_utf8_lossy(&raw).into_owned();
        let child = format!("{display}/{name}");
        let is_dir = info.st_mode & libc::S_IFMT == libc::S_IFDIR;
        let mut item = describe(dir, &raw, &child, &name, &info)?;
        if watch {
            item["identity"] = json!(format!("{}:{}", info.st_dev, info.st_ino));
            item["version"] = json!(version(&info));
        }
        out.push(item);
        if is_dir && depth > 1 {
            let next = open_dir_at(dir, &raw)?;
            list_rec(&next, &child, depth - 1, out, watch)?;
        }
    }
    Ok(())
}

// 文件内容和元信息都可被后台作业修改，分段读取和提交前用同一版本校验。
fn version(info: &libc::stat) -> String {
    format!(
        "{:x}-{:x}-{:x}-{:x}-{:x}-{:x}-{:x}",
        info.st_dev,
        info.st_ino,
        info.st_size,
        info.st_mtime,
        info.st_mtime_nsec,
        info.st_ctime,
        info.st_ctime_nsec
    )
}

fn file_stat(file: &std::fs::File) -> Result<libc::stat, i32> {
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(file.as_raw_fd(), &mut info) } < 0 {
        return Err(errno_code(last_errno()));
    }
    Ok(info)
}

fn open_entry(req: &Value) -> Result<(std::fs::File, libc::stat), i32> {
    let spec = parse_path(str_field(req, "path").ok_or(400)?)?;
    if spec.is_root() {
        return Err(403);
    }
    let parent = open_parent(&spec, false)?;
    let name = CString::new(spec.name()).map_err(|_| 400)?;
    let fd = unsafe {
        libc::openat(
            parent.fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(errno_code(last_errno()));
    }
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let info = file_stat(&file)?;
    let kind = info.st_mode & libc::S_IFMT;
    if kind != libc::S_IFREG && !(kind == libc::S_IFDIR && req["op"] == "Permissions") {
        return Err(403);
    }
    if str_field(req, "version").is_some_and(|v| v != version(&info)) {
        return Err(409);
    }
    Ok((file, info))
}

fn read_file(req: &Value) -> Result<Value, i32> {
    let (file, info) = open_entry(req)?;
    let size = info.st_size as u64;
    let rev = version(&info);
    if req["op"] == "FileInfo" {
        return Ok(json!({"size":size,"version":rev}));
    }
    let start = u64_field(req, "offset").unwrap_or(0);
    let length = u64_field(req, "length").unwrap_or(size);
    if length > FILE as u64 || start > size || length > size - start {
        return Err(413);
    }
    let mut data = vec![0; length as usize];
    file.read_exact_at(&mut data, start).map_err(|_| 409)?;
    if version(&file_stat(&file)?) != rev {
        return Err(409);
    }
    if req["op"] == "Replace" {
        let text = std::str::from_utf8(&data).map_err(|_| 400)?;
        let find = str_field(req, "find")
            .filter(|s| !s.is_empty())
            .ok_or(400)?;
        let replacement = str_field(req, "replace").ok_or(400)?;
        let count = text.matches(find).count();
        if count == 0 {
            return Ok(json!({"count":0,"version":rev}));
        }
        // 在分配结果前限制展开大小，单字符匹配不能将小文件扩成无界字符串。
        if text.len() - find.len() * count + replacement.len() * count > FILE {
            return Err(413);
        }
        let mut out = publish(req, text.replace(find, replacement).as_bytes(), Some(&rev))?;
        out["count"] = json!(count);
        return Ok(out);
    }
    Ok(json!({"data": b64(&data),"version":rev,"size":size}))
}

fn run_file(req: &Value) -> Result<Value, i32> {
    let path = parse_path(str_field(req, "path").ok_or(400)?)?.display;
    let (cwd, name) = path.rsplit_once('/').ok_or(400)?;
    let runtime = match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("js" | "mjs" | "cjs") => "/usr/bin/node",
        Some("sh") => "/bin/bash",
        Some("py") => "/usr/bin/python3.12",
        _ => return Err(400),
    };
    // 运行前校验编辑器看到的版本。固定解释器和独立 argv，含空格或 Shell 符号的文件名也仅作路径。
    str_field(req, "version").ok_or(400)?;
    open_entry(req)?;
    Ok(crate::process::command(
        &json!({"argv":[runtime,"--",path],"cwd":cwd,
        "seconds":15,"env":req["env"]}),
    ))
}

fn write_file(req: &Value) -> Result<Value, i32> {
    let data = unb64(str_field(req, "data").ok_or(400)?)?;
    if data.len() > 8 * FILE {
        return Err(413);
    }
    publish(req, &data, str_field(req, "version"))
}

fn check_target(
    parent: &Dir,
    target: &CString,
    expected: Option<&str>,
) -> Result<libc::mode_t, i32> {
    let (current, mode) = match stat_at(parent, target.as_bytes()) {
        Ok(info) if info.st_mode & libc::S_IFMT == libc::S_IFREG => {
            (version(&info), info.st_mode & 0o777)
        }
        Ok(_) => return Err(403),
        Err(404) => (String::new(), 0o600),
        Err(e) => return Err(e),
    };
    if expected.is_some_and(|v| v != current) {
        return Err(409);
    }
    // IDE 的版本化编辑须保留原执行位，新建和未指定版本的上传继续默认私有。
    Ok(if expected.is_some() { mode } else { 0o600 })
}

fn publish(req: &Value, data: &[u8], expected: Option<&str>) -> Result<Value, i32> {
    let spec = parse_path(str_field(req, "path").ok_or(400)?)?;
    if spec.is_root() {
        return Err(403);
    }
    let parent = open_parent(&spec, true)?;
    let target = CString::new(spec.name()).map_err(|_| 400)?;

    // 目标若是链接或目录，拒绝写入；普通文件通过同目录 rename 原子替换。
    let mode = check_target(&parent, &target, expected)?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sequence = TEMP.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(
        ".upload-{:x}-{:x}-{:x}",
        std::process::id(),
        stamp,
        sequence
    );
    let temp = CString::new(temp_name.as_str()).map_err(|_| 400)?;
    let fd = unsafe {
        libc::openat(
            parent.fd,
            temp.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(errno_code(last_errno()));
    }

    let mut written = 0usize;
    while written < data.len() {
        let count =
            unsafe { libc::write(fd, data[written..].as_ptr().cast(), data.len() - written) };
        if count < 0 {
            let err = last_errno();
            if err == libc::EINTR {
                continue;
            }
            unsafe {
                libc::close(fd);
                libc::unlinkat(parent.fd, temp.as_ptr(), 0);
            }
            return Err(errno_code(err));
        }
        written += count as usize;
    }
    if unsafe { libc::fchmod(fd, mode) } < 0 {
        let err = last_errno();
        unsafe {
            libc::close(fd);
            libc::unlinkat(parent.fd, temp.as_ptr(), 0);
        }
        return Err(errno_code(err));
    }
    if unsafe { libc::close(fd) } < 0 {
        let err = last_errno();
        unsafe {
            libc::unlinkat(parent.fd, temp.as_ptr(), 0);
        }
        return Err(errno_code(err));
    }
    let result = if expected == Some("") {
        rename_noreplace(&parent, temp.as_bytes(), &parent, target.as_bytes())
    } else {
        check_target(&parent, &target, expected).and_then(|_| {
            if unsafe { libc::renameat(parent.fd, temp.as_ptr(), parent.fd, target.as_ptr()) } < 0 {
                return Err(errno_code(last_errno()));
            }
            Ok(())
        })
    };
    if let Err(err) = result {
        unsafe {
            libc::unlinkat(parent.fd, temp.as_ptr(), 0);
        }
        return Err(err);
    }
    let info = stat_at(&parent, target.as_bytes())?;
    Ok(
        json!({"path": spec.display, "name": spec.name(), "type": "file",
        "entry":entry(&spec.display,&spec.name(),&info),"version":version(&info)}),
    )
}

fn permissions(req: &Value) -> Result<Value, i32> {
    let (file, info) = open_entry(req)?;
    let fd = file.as_raw_fd();
    if !req["owner"].is_null() || !req["group"].is_null() {
        // 沙箱只允许既有的 user 身份，不能通过 chown 引入其他 UID/GID。
        if ["owner", "group"]
            .iter()
            .any(|k| !req[k].is_null() && req[k] != "user")
            || unsafe { libc::fchown(fd, 1000, 1000) } < 0
        {
            return Err(403);
        }
    }
    if let Some(mode) = u64_field(req, "mode") {
        let required = if info.st_mode & libc::S_IFMT == libc::S_IFDIR {
            0o500
        } else {
            0o400
        };
        if mode > 0o777 || mode & required != required {
            return Err(400);
        }
        if unsafe { libc::fchmod(fd, mode as libc::mode_t) } < 0 {
            return Err(errno_code(last_errno()));
        }
    }
    stat_path(req)
}

fn stat_path(req: &Value) -> Result<Value, i32> {
    let spec = parse_path(str_field(req, "path").ok_or(400)?)?;
    let parent = open_parent(&spec, false)?;
    let name = if spec.is_root() {
        b".".to_vec()
    } else {
        spec.name().into_bytes()
    };
    let info = stat_at(&parent, &name)?;
    Ok(json!({"entry": describe(&parent, &name, &spec.display, &spec.name(), &info)?}))
}

fn list_dir(req: &Value) -> Result<Value, i32> {
    let spec = parse_path(str_field(req, "path").ok_or(400)?)?;
    let depth = u64_field(req, "depth").unwrap_or(1);
    if depth == 0 || depth > MAX_DEPTH {
        return Err(400);
    }
    let dir = if spec.is_root() {
        open_root(&spec.root)?
    } else {
        let parent = open_parent(&spec, false)?;
        open_dir_at(&parent, spec.name().as_bytes())?
    };
    let mut entries = Vec::new();
    list_rec(
        &dir,
        &spec.display,
        depth,
        &mut entries,
        req["op"] == "WatchSnapshot",
    )?;
    if req["op"] == "Find" {
        // 仅在已获授权的目录内匹配文件名，glob 本身无权遍历链接或切换根目录。
        let pattern = c_path(
            str_field(req, "pattern")
                .filter(|s| !s.is_empty() && s.len() <= 255 && !s.contains('/'))
                .ok_or(400)?,
        )?;
        entries.retain(|item| {
            str_field(item, "name")
                .and_then(|v| c_path(v).ok())
                .is_some_and(|name| unsafe {
                    libc::fnmatch(pattern.as_ptr(), name.as_ptr(), 0) == 0
                })
        });
    }
    entries.sort_by(|left, right| {
        left["path"]
            .as_str()
            .unwrap_or("")
            .cmp(right["path"].as_str().unwrap_or(""))
    });
    if req["op"] == "WatchSnapshot" {
        return Ok(json!({"path":spec.display, "entries":entries}));
    }
    Ok(json!({"entries": entries}))
}

fn make_dir(req: &Value) -> Result<Value, i32> {
    let spec = parse_path(str_field(req, "path").ok_or(400)?)?;
    if spec.is_root() {
        return Err(403);
    }
    let parent = open_parent(&spec, true)?;
    let name = CString::new(spec.name()).map_err(|_| 400)?;
    if unsafe { libc::mkdirat(parent.fd, name.as_ptr(), 0o777) } < 0 {
        return Err(errno_code(last_errno()));
    }
    let info = stat_at(&parent, name.as_bytes())?;
    Ok(json!({"entry": entry(&spec.display, &spec.name(), &info)}))
}

fn remove_at(parent: &Dir, name: &[u8]) -> Result<(), i32> {
    let info = stat_at(parent, name)?;
    if info.st_mode & libc::S_IFMT == libc::S_IFDIR {
        let dir = open_dir_at(parent, name)?;
        for child in read_names(dir.fd)? {
            remove_at(&dir, &child)?;
        }
        let name = CString::new(name).map_err(|_| 400)?;
        if unsafe { libc::unlinkat(parent.fd, name.as_ptr(), libc::AT_REMOVEDIR) } < 0 {
            return Err(errno_code(last_errno()));
        }
    } else {
        let name = CString::new(name).map_err(|_| 400)?;
        if unsafe { libc::unlinkat(parent.fd, name.as_ptr(), 0) } < 0 {
            return Err(errno_code(last_errno()));
        }
    }
    Ok(())
}

fn remove_path(req: &Value) -> Result<Value, i32> {
    let spec = parse_path(str_field(req, "path").ok_or(400)?)?;
    if spec.is_root() {
        return Err(403);
    }
    let parent = open_parent(&spec, false)?;
    remove_at(&parent, spec.name().as_bytes())?;
    Ok(json!({}))
}

fn rename_noreplace(src: &Dir, from: &[u8], dst: &Dir, to: &[u8]) -> Result<(), i32> {
    let from = CString::new(from).map_err(|_| 400)?;
    let to = CString::new(to).map_err(|_| 400)?;
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            src.fd,
            from.as_ptr(),
            dst.fd,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = last_errno();
    if !matches!(error, libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) {
        return Err(errno_code(error));
    }
    // 部分 gVisor 文件系统不支持 RENAME_NOREPLACE。普通文件先独占目标硬链接，
    // 再删源名，第二步失败至多留下两个名字，不会覆盖已有文件或丢失内容。
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(src.fd, from.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } < 0 {
        return Err(errno_code(last_errno()));
    }
    if stat.st_mode & libc::S_IFMT == libc::S_IFDIR {
        if unsafe { libc::mkdirat(dst.fd, to.as_ptr(), 0o700) } < 0 {
            return Err(errno_code(last_errno()));
        }
        if unsafe { libc::renameat(src.fd, from.as_ptr(), dst.fd, to.as_ptr()) } < 0 {
            let err = last_errno();
            unsafe {
                libc::unlinkat(dst.fd, to.as_ptr(), libc::AT_REMOVEDIR);
            }
            return Err(errno_code(err));
        }
    } else {
        if unsafe { libc::linkat(src.fd, from.as_ptr(), dst.fd, to.as_ptr(), 0) } < 0 {
            return Err(errno_code(last_errno()));
        }
        if unsafe { libc::unlinkat(src.fd, from.as_ptr(), 0) } < 0 {
            return Err(errno_code(last_errno()));
        }
    }
    Ok(())
}

fn move_path(req: &Value) -> Result<Value, i32> {
    let source = parse_path(str_field(req, "path").ok_or(400)?)?;
    let target = parse_path(
        str_field(req, "newPath")
            .or_else(|| str_field(req, "new_path"))
            .ok_or(400)?,
    )?;
    if source.is_root() || target.is_root() || source.root != target.root {
        return Err(403);
    }
    let source_dir = open_parent(&source, false)?;
    let target_dir = open_parent(&target, true)?;
    rename_noreplace(
        &source_dir,
        source.name().as_bytes(),
        &target_dir,
        target.name().as_bytes(),
    )?;
    Ok(json!({"path": target.display, "name": target.name()}))
}

pub fn dispatch(req: &Value) -> Value {
    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    let result = match op {
        "read" | "FileInfo" | "Replace" => read_file(req),
        "write" => write_file(req),
        "RunFile" => run_file(req),
        "Stat" => stat_path(req),
        "ListDir" | "Find" | "WatchSnapshot" => list_dir(req),
        "Permissions" => permissions(req),
        "MakeDir" => make_dir(req),
        "Remove" => remove_path(req),
        "Move" => move_path(req),
        _ => Err(400),
    };
    match result {
        Ok(value) => value,
        Err(code) => json!({"error": code}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricts_paths() {
        assert!(parse_path("a/b").is_ok());
        assert!(parse_path("/home/user").is_ok());
        assert!(parse_path("/mnt/data/x").is_ok());
        assert!(parse_path("/etc/passwd").is_err());
        assert!(parse_path("/mnt").is_err());
        assert!(parse_path("../x").is_err());
        assert!(parse_path("/home/user/a/../../etc").is_err());
    }

    #[test]
    fn formats_modes() {
        assert_eq!(filemode(libc::S_IFDIR | 0o755), "drwxr-xr-x");
        assert_eq!(filemode(libc::S_IFREG | 0o600), "-rw-------");
        assert_eq!(filemode(libc::S_IFLNK | 0o777), "lrwxrwxrwx");
    }
}
