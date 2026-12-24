import { Buffer } from "node:buffer";
import { env } from "node:process";

type Session = { sandboxID: string; envdAccessToken: string };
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
          "content-type": "application/json",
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
  async create(templateID = "base", timeout = 300, options: object = {}) {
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
