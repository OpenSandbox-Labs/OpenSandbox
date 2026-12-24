// 只用浏览器首选语言。手动切换保存在本站，登录票据仍由原标签页持有。
const preference = "opensandbox.language"
function preferredLanguage() {
  const saved = localStorage.getItem(preference)
  if (saved === "en" || saved === "zh-CN") return saved
  return /^zh(?:-|$)/i.test(navigator.language) ? "zh-CN" : "en"
}
function switchLanguage() {
  localStorage.setItem(preference, preferredLanguage() === "en" ? "zh-CN" : "en")
  location.reload()
}
if (document.getElementById("root")) {
  const lang = preferredLanguage()
  document.documentElement.lang = lang
  const bundle = document.createElement("script")
  bundle.src = lang === "en" ? "/assets/console.en.js" : "/assets/console.js"
  document.head.append(bundle)
} else {
  const target = preferredLanguage() === "en" ? "/help/en" : "/help"
  if (location.pathname !== target) location.replace(target + location.hash)
  document.getElementById("language").onclick = switchLanguage
}
