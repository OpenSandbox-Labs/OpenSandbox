// 内置演示数据按 ID 与初始值同时判断。租户重命名后按原文显示。
const names = {
  demo: ["默认工作区", "Default workspace"],
  other: ["协作工作区", "Shared workspace"],
  "pool-local": ["本机 gVisor", "Local gVisor"]
}
export function displayName(row) {
  const name = names[row.id]
  return document.documentElement.lang === "en" && name && name[0] === row.name ? name[1] : row.name
}
