# Console settings at a glance

[Configuration index](README.md) · [简体中文](console.zh-CN.md)

Open `/sandbox/` on your deployment and select a workspace in the upper left. Sign in at `/admin/` to manage the platform. See the [quickstart](../quickstart.md) for first-time access. **…** opens **More actions** on a row.

## Workspace owners and collaborators

Use **Sandbox instances** to change one sandbox. Use **Sandbox templates** to reuse settings for future sandboxes. Viewers cannot change these settings.

| Task | Where to go | What changes and how to check |
| --- | --- | --- |
| [Configure a template](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/template.html) | Sandbox templates → Create template or … → Edit template | Set the base environment, resources, startup command, readiness check and volume mounts. Select **Save and build** and check that the new version is ready. Existing instances stay unchanged. Templates with environment variables require an owner. |
| Size a new sandbox | Sandbox instances → Create sandbox | The template supplies defaults. For `base` these are 1 core, 256 MiB of memory and 64 MiB of disk. Adjust CPU in 0.25-core steps. Pool selection defaults to automatic. Verify the pool in **Instance details**. |
| [Resize an existing sandbox](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/resize.html) | Sandbox instances → … → Resize | For fixed-size instances, check **Minimum size** before shrinking and **Effective size** afterward. For a paused instance, check after resuming. |
| [Pause and wake](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/pause.html) | Create sandbox or Sandbox instances → … → Instance settings | The console prefills 1,800 seconds of runtime, a 60-second idle timeout and 86,400 seconds of pause retention. Auto-pause and wake on request start enabled. You can change the idle timeout and switches later. Disabling auto-pause releases the instance and its default private volume at expiry. |
| [Allow outbound requests and inject credentials](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/headers.html) | Networking → Create sandbox → Egress and credential injection | Egress starts disabled. Allow the destination, then add headers for a trusted target such as `api.example.com:443`. Headers apply to every path on that target. Check **Networking → Egress audit** after a request. [Use the SDK](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/update-network.html) to change rules while running. |
| [Preview a service](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/preview.html) | Sandbox instances → … → Instance settings → Allowed preview ports | Enter the listening port and test it under **Tools → Port preview**. Clear the field to disable previews. Access still requires authorization. |
| Set workspace alerts | Monitoring and alerts → Alert rules → New alert rule | The form starts with memory utilization ≥ 85%. You can choose CPU, disk or request metrics. Check **Alert history** after the rule fires. |

A direct [`POST /sandboxes`](../guides/serverless.md) request defaults to 300 seconds of runtime if you omit `timeout`.

### Try autoscaling

1. Open **Sandbox instances → Create sandbox**, choose Base Runtime and enable **Scale CPU and memory with load**. This option is unavailable when creating from a snapshot.
2. Set CPU to 0.5–1 core and memory to 256–512 MiB. Select **Create sandbox**.
3. Click the instance name. Check **Autoscaling minimum** and **Quota limit**. The sandbox starts at the minimum and reserves quota at the maximum. Disk size stays fixed and [autoscaling](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/auto.html) disables manual resizing. When done, choose **… → Release** for the test sandbox.

## Workspace owners only

| Task | Where to go | What changes and how to check |
| --- | --- | --- |
| [Invite a member](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/members.html) | Workspace members → Add member | The default role is Viewer. Choose Collaborator for code execution and file access. Check the role after the member accepts. |
| [Grant application access](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/keys.html) | API Keys → Create API key | The form defaults to **Full access** and **All addresses**. Blank expiration means no expiry. Restrict actions, sandbox or template, source IP and lifetime as needed. |
| Pass a secret to a program | API Keys → Environment variable secrets → Create secret | Set the variable name under **Create sandbox → Reference secret**. Programs inside the sandbox can read the value. Prefer outbound header injection for external API authentication. |
| [Prewarm images or instances](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/pool.html) | Sandbox templates → Image prewarming or Configure prewarming | Image prewarming stages files only. Check **Ready nodes**. Empty instances consume running quota. Enabling prewarming defaults to one idle instance with a 300-second lifetime. Check **Idle instances**. Templates with environment variables, volume mounts or a read-only application artifact cannot prewarm instances. |
| [Adjust quotas](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/quota.html) | Quotas → Quota usage | Select a workspace and choose **Adjust** to cap instances, resources or concurrency within account limits. Clear the field to inherit the limit. For more capacity, select **Account total → Request quota adjustment**. Check **Effective value** under **Request history**. |

## Platform administrators

Use the Operations console. On-call engineers can also change scheduling, allocation alerts and image import policies. Quota approvers can also review requests. Read-only observers cannot make changes.

| Task | Where to go | What changes and how to check |
| --- | --- | --- |
| Send sign-in codes | Email service → Configure sender email | Enter the platform's Gmail SMTP address and app password. Select **Verify and save**, then **Send test email**. Check the inbox. |
| Allocate quota | Tenants and quotas → Default quotas | Defaults apply only to new accounts. Raise existing account limits through **Quota approvals**. To change one workspace, select it under **Tenants and quotas → Quota details**. |
| Limit image imports | Tenants and quotas → Global import policy | Set allowed registries, archive and extracted size limits in GiB, and concurrent imports. Override these under **Quota details → Workspace → Import policy**. |
| Set [pool overcommit ratios](../scheduling.md) | Resource pools and nodes → Resource pools → … → Resource pool settings | CPU, memory and disk default to 1× in gVisor pools. Ranges are 1–16×, 1–4× and 1–4× respectively. The optional preset fills in 2×, 1.5× and 1.2×. After saving, check **Effective overcommit ratio** in pool details. |
| Configure [memory pressure and migration](../pressure-management.md) | Resource pools and nodes → Resource pools → … → Resource pool settings → Memory pressure protection | Automatic mode defaults to an 85% trigger, 75% recovery, one concurrent migration per source worker and a 300-second cooldown. Migration requires compatible recovery settings, shared storage and different hosts in the same pool. Click a worker ID under **Worker** and check **Pressure response history**. |
| Change one worker | Resource pools and nodes → Worker → … → Worker settings | Change the scheduling status. Only platform administrators can change pool assignment, allocation limits and reserved capacity (0–90%). Moving a worker to another pool requires that no instances, volumes or snapshots remain attached. |
