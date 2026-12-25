import sections from "../portal/sections.json"

// 仅迁移已知章节。旧地址的查询参数、登录票据和任意片段均不得带到官网。
const path = location.pathname
const lang = path.endsWith("/en") || path.endsWith(".en.html") ? "en"
  : /\/zh(-CN)?$/.test(path) ? "zh-CN" : preferredLanguage()
const slug = location.hash.slice(1)
const known = Object.values(sections).flat().includes(slug)
location.replace(docsUrl(lang) + (known ? "manual/" + slug + ".html" : ""))
