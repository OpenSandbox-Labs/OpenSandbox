import { randomUUID } from "node:crypto";
import { Buffer } from "node:buffer";
import { env } from "node:process";

export type FirstCommand =
  | { error: { code: number; reason: string } }
  | { pid: number; exitCode: number; exitCause: string; truncated: boolean; stdout: Buffer; stderr: Buffer };
type Session = { sandboxID: string; envdAccessToken: string };
export type VolumeMount = { name: string; path: string; subPath?: string; readOnly?: boolean };
export type CreateOptions = { volumeMounts?: readonly VolumeMount[]; keepWorkspace?: boolean };
type Request = (
  method: string,
  path: string,
  body?: object,
  headers?: Record<string, string>,
) => Promise<Buffer>;
function path(id: string) {
  if (!/^rl-[a-zA-Z0-9_-]+$/.test(id)) throw Error("invalid sandbox ID");
  return "/sandboxes/" + id;
}
export type ImportJob = {
  id: string;
  status: "queued" | "building" | "ready" | "failed";
  templateID?: string;
  imageDigest?: string;
  sourceDigest?: string;
  snapshotID?: string | null;
  revision?: string;
  publishedDigest?: string;
  autoUpdate?: boolean;
  error?: string;
  stage?: string;
  logs?: string[];
};
type ArchiveOptions = {
  cpuCount?: number; memoryMB?: number; diskSizeMB?: number;
  description?: string; snapshot?: boolean; prewarm?: number;
};
export type ImportOptions = ArchiveOptions & {
  credentialID?: string; autoUpdate?: boolean;
  startCommand?: string; initCommand?: string; readyCommand?: string;
};
function importID(id: string) {
  if (!/^[a-zA-Z0-9_-]+$/.test(id)) throw Error("invalid import or credential ID");
  return id;
}
export class Client {
  #request: Request;
  constructor(endpoint = env.OPENSANDBOX_URL, key = env.E2B_API_KEY) {
    if (!endpoint || !key) throw Error("set OPENSANDBOX_URL and E2B_API_KEY");
    const url = new URL(endpoint);
    if (
      !(
        url.protocol === "https:" ||
        (url.protocol === "http:" &&
          ["127.0.0.1", "[::1]"].includes(url.hostname))
      ) ||
      endpoint.includes("@") ||
      url.pathname !== "/" ||
      url.search ||
      url.hash
    )
      throw Error("expected HTTPS or loopback HTTP origin");
    // 仅向固定网关发送凭据。文件与命令由会话令牌授权。
    this.#request = async (method, path, body, headers) => {
      const binary = Buffer.isBuffer(body);
      const res = await fetch(url.origin + path, {
        method,
        headers: headers ?? {
          "x-api-key": key,
          "content-type": binary ? "application/octet-stream" : "application/json",
        },
        body: binary ? new Uint8Array(body) : JSON.stringify(body),
        redirect: "error",
        signal: AbortSignal.timeout(120000),
      });
      if (!res.ok) {
        await res.body?.cancel();
        throw Error(
          "HTTP " + res.status + ", request " + res.headers.get("x-request-id"),
        );
      }
      return Buffer.from(await res.arrayBuffer());
    };
  }
  async #imports(method: string, suffix = "", body?: object) {
    const bytes = await this.#request(method, "/template-imports" + suffix, body);
    return bytes.length ? JSON.parse(bytes.toString()) : undefined;
  }
  async imports() {
    return this.#imports("GET");
  }
  async importImage(name: string, image: string, options: ImportOptions = {}): Promise<ImportJob> {
    return this.#imports("POST", "", { ...options, name, image });
  }
  async uploadImage(name: string, archive: Buffer, options: ArchiveOptions = {}): Promise<ImportJob> {
    if (!archive.length) throw Error("expected a nonempty Docker archive");
    // 归档查询参数显式列举，拒绝意外带入凭证。
    const query = new URLSearchParams({ name });
    for (const [key, value] of Object.entries(options)) {
      if (!["cpuCount","memoryMB","diskSizeMB","snapshot","prewarm","description"].includes(key))
        throw Error("unsupported archive option");
      if (value !== undefined) query.set(key, String(value));
    }
    if ((await this.imports()).multipart !== true) {
      if (archive.length > 256 * 1024 * 1024) throw Error("gateway archive limit is 256 MiB");
      return this.#imports("POST", "/upload?" + query, archive);
    }
    const { id, urls, partSize } = await this.#imports("POST", "/uploads", { ...options, name, size: archive.length });
    const path = "/uploads/" + importID(id);
    try {
      if (!Number.isSafeInteger(partSize) || partSize <= 0 || !Array.isArray(urls) ||
          urls.length !== Math.ceil(archive.length / partSize)) throw Error("invalid upload plan");
      const etags = [];
      for (const [index, url] of urls.entries()) {
        // 签名仅授权当前分片，禁止携带网关密钥或跟随重定向。
        const res = await fetch(url, {
          method: "PUT", redirect: "error", signal: AbortSignal.timeout(120000),
          body: new Uint8Array(archive.subarray(index * partSize, (index + 1) * partSize)),
        }).catch(() => { throw Error("part upload failed"); });
        await res.body?.cancel();
        const tag = res.headers.get("etag");
        if (!res.ok || !tag) throw Error("part upload failed");
        etags.push(tag);
      }
      return await this.#imports("POST", path + "/complete", { etags });
    } catch (error) {
      await this.#imports("DELETE", path).catch(() => {});
      throw error;
    }
  }
  async importJob(id: string, action?: "retry" | "check" | "stop"): Promise<ImportJob> {
    const path = "/" + importID(id);
    if (!action) return this.#imports("GET", path);
    if (!["retry", "check", "stop"].includes(action)) throw Error("invalid import action");
    return this.#imports("POST", path + "/" + action, {});
  }
  async importMemory(id: string) {
    return this.#imports("GET", "/" + importID(id) + "/memory");
  }
  async waitImport(id: string, timeoutMs = 900000): Promise<ImportJob & {templateID: string}> {
    const end = performance.now() + timeoutMs;
    while (performance.now() < end) {
      const job = await this.importJob(id);
      if (job.status === "failed") throw Error(job.error || "image import failed");
      if (job.status === "ready" && job.templateID) return {...job, templateID: job.templateID};
      await new Promise(resolve => setTimeout(resolve, Math.min(1000, end - performance.now())));
    }
    throw Error("image import still pending");
  }
  async addRegistry(name: string, registry: string, username: string, password: string) {
    return this.#imports("POST", "/credentials", {name, registry, username, password});
  }
  async removeRegistry(id: string) {
    return this.#imports("DELETE", "/credentials/" + importID(id));
  }
  async buildTemplate(
    teamID: string,
    name: string,
    runtimeConfig: object,
  ): Promise<string> {
    return JSON.parse(
      (
        await this.#request("POST", "/pop/2026-08-20/templates", {
          teamID,
          name,
          runtimeConfig,
        })
      ).toString(),
    ).templateID;
  }
  // 继续透传网络等已有选项，省略挂载和显式空列表由服务端分别处理。
  async create<T extends object>(templateID = "base", timeout = 300, options?: T & CreateOptions) {
    return new Sandbox(
      this.#request,
      JSON.parse(
        (
          await this.#request("POST", "/sandboxes", {
            templateID,
            timeout,
            ...options,
          })
        ).toString(),
      ),
    );
  }
  async createAndRun(argv: string[], templateID = "base", timeout = 300, timeoutMs = 30000) {
    if (!argv.length) throw Error("missing command");
    const info = JSON.parse((await this.#request("POST", "/sandboxes", {
      templateID, timeout, firstCommand: { cmd: argv[0], args: argv.slice(1), timeoutMs },
    })).toString());
    // 旧网关可能忽略首命令。由调用者决定是否重试，始终返回已创建的实例。
    const first = info.firstCommand ?? { error: { code: 501, reason: "unsupported" } };
    const result: FirstCommand = first.error ? first : {
      ...first, stdout: Buffer.from(first.stdout, "base64"), stderr: Buffer.from(first.stderr, "base64"),
    };
    return { sandbox: new Sandbox(this.#request, info), result };
  }
  async resume(id: string) {
    return new Sandbox(
      this.#request,
      JSON.parse(
        (await this.#request("POST", path(id) + "/connect")).toString(),
      ),
    );
  }
}
export class Sandbox {
  readonly git = new Git(this);
  readonly id: string;
  #request: Request;
  #headers: Record<string, string>;
  constructor(request: Request, info: Session) {
    this.#request = request;
    this.id = info.sandboxID;
    path(this.id);
    this.#headers = {
      "e2b-sandbox-id": this.id,
      "x-access-token": info.envdAccessToken,
    };
  }
  async pause() {
    await this.#request("POST", path(this.id) + "/pause");
  }
  async destroy() {
    await this.#request("DELETE", path(this.id));
  }
  async write(file: string, data: Uint8Array) {
    await this.#request(
      "POST",
      "/files?path=" + encodeURIComponent(file),
      Buffer.from(data),
      { ...this.#headers, "content-type": "application/octet-stream" },
    );
  }
  read(file: string) {
    return this.#request(
      "GET",
      "/files?path=" + encodeURIComponent(file),
      undefined,
      this.#headers,
    );
  }
  async run(argv: string[], timeoutMs = 30000) {
    if (!argv.length) throw Error("missing command");
    const body = Buffer.from(
      JSON.stringify({ process: { cmd: argv[0], args: argv.slice(1) } }),
    );
    const header = Buffer.alloc(5);
    header.writeUInt32BE(body.length, 1);
    let bytes = await this.#request(
      "POST",
      "/process.Process/Start",
      Buffer.concat([header, body]),
      {
        ...this.#headers,
        "content-type": "application/connect+json",
        "connect-protocol-version": "1",
        "connect-timeout-ms": String(timeoutMs),
      },
    );
    const stdout: Buffer[] = [],
      stderr: Buffer[] = [];
    let pid: number | undefined, exitCode: number | undefined;
    // 截断的流不能当作命令成功。
    while (bytes.length >= 5) {
      const flag = bytes[0],
        end = 5 + bytes.readUInt32BE(1);
      if (end > bytes.length) break;
      const packet = JSON.parse(bytes.subarray(5, end).toString());
      bytes = bytes.subarray(end);
      if (
        flag === 2 &&
        !bytes.length &&
        !packet.error &&
        pid !== undefined &&
        exitCode !== undefined
      )
        return {
          pid,
          exitCode,
          stdout: Buffer.concat(stdout),
          stderr: Buffer.concat(stderr),
        };
      if (flag || exitCode !== undefined) break;
      const event = packet.event;
      if (event.start) pid = event.start.pid;
      if (event.end) exitCode = event.end.exitCode;
      if (event.data?.stdout)
        stdout.push(Buffer.from(event.data.stdout, "base64"));
      if (event.data?.stderr)
        stderr.push(Buffer.from(event.data.stderr, "base64"));
    }
    throw Error("incomplete command stream");
  }
}

export class Git {
  private readonly box: Sandbox;
  constructor(box: Sandbox) { this.box = box; }

  async #run(...args: string[]) {
    const result = await this.box.run(["git", ...args]);
    if (result.exitCode) throw Error(result.stderr.toString() || "git failed");
    return result.stdout;
  }

  async clone(httpsUrl: string, dir = "repo") {
    // 凭据由出口代理注入，不能留在进程参数或远端配置中。
    if (!/^https:\/\/[^/]/.test(httpsUrl) || /[@?#\\\r\n]/.test(httpsUrl) || !URL.canParse(httpsUrl))
      throw Error("expected credential-free HTTPS repository URL");
    await this.#run("clone", "--", httpsUrl, dir);
    return dir;
  }

  diff(dir = "repo") {
    return this.#run("-C", dir, "diff", "--binary", "HEAD", "--");
  }

  async apply(patch: Uint8Array, dir = "repo") {
    // 文件接口和命令共用沙箱主目录，-C 后须使用绝对路径。
    const file = "/home/user/.patch-" + randomUUID();
    try {
      await this.box.write(file, patch);
      await this.#run("-C", dir, "apply", "--", file);
    } finally {
      if ((await this.box.run(["rm", "-f", "--", file])).exitCode)
        throw Error("failed to remove patch");
    }
  }

  async branch(name: string, dir = "repo") {
    await this.#run("-C", dir, "switch", "-c", name);
    return name;
  }

  async checkout(name: string, dir = "repo") {
    await this.#run("-C", dir, "switch", "--", name);
    return name;
  }

  async branches(dir = "repo") {
    const data = await this.#run("-C", dir, "branch", "--format=%(refname:short)");
    return data.toString().split("\n").filter(Boolean);
  }

  async log(dir = "repo", limit = 20) {
    const data = await this.#run("-C", dir, "log", "--oneline", "--max-count=" + limit);
    return data.toString().split("\n").filter(Boolean);
  }

  async commit(message: string, dir = "repo") {
    await this.#run("-C", dir, "add", "-A");
    // 只为本次提交补齐缺失的作者信息，不写入仓库配置。
    const keys = (await this.#run("-C", dir, "config", "--name-only", "--list"))
      .toString().split("\n");
    const options: string[] = [];
    if (!keys.includes("user.name")) options.push("-c", "user.name=OpenSandbox");
    if (!keys.includes("user.email")) options.push("-c", "user.email=agent@opensandbox.invalid");
    await this.#run("-C", dir, ...options, "commit", "-m", message);
    return (await this.#run("-C", dir, "rev-parse", "HEAD")).toString().trim();
  }
}
