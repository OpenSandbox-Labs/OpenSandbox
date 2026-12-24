// CDP 独立上下文内的同步采样。只画固定色块，绝不复制原像素、图片、文字或表单值。
(() => {
  if (location.protocol !== "http:" || !["localhost","127.0.0.1"].includes(location.hostname)
      || location.search || location.hash || document.readyState === "loading") return null
  const nodes = document.querySelectorAll("*")
  if (nodes.length > 640 || !document.body || !innerWidth || !innerHeight) return null
  const privateNode = "iframe,frame,object,embed,canvas,video,audio,svg,img,picture,dialog,[contenteditable],[data-private],[data-sensitive],input[type=password],input[type=file]"
  if (document.querySelector(privateNode)) return null
  const secret = /pass(word|code)?|secret|token|auth|otp|one-time|credit|cc-|cvv|pin\b|密码|验证码|密钥|口令/i
  const canvas = document.createElement("canvas")
  const scale = Math.min(1, 640 / innerWidth, 480 / innerHeight)
  canvas.width = Math.round(innerWidth * scale)
  canvas.height = Math.round(innerHeight * scale)
  const ctx = canvas.getContext("2d")
  if (!ctx) return null
  ctx.scale(scale, scale)
  ctx.fillStyle = "#ffffff"
  ctx.fillRect(0, 0, innerWidth, innerHeight)
  // 只使用量化后的几何信息和预设颜色，不让页面通过原始样式或文字内容进入导出文件。
  const rounded = n => Math.round(n / 8) * 8
  let visible = false
  for (const node of nodes) {
    if (node.shadowRoot || node.localName.includes("-")) return null
    if (["name","id","autocomplete","placeholder","aria-label","type"].some(key => secret.test(node.getAttribute(key) || ""))) return null
    const style = getComputedStyle(node)
    if (style.backgroundImage !== "none") return null
    if (style.display === "none" || style.visibility !== "visible" || style.opacity === "0") continue
    const rect = node.getBoundingClientRect()
    if (rect.right <= 0 || rect.bottom <= 0 || rect.left >= innerWidth || rect.top >= innerHeight || rect.width < 4 || rect.height < 4) continue
    const [x,y,w,h] = [rect.x,rect.y,rect.width,rect.height].map(rounded)
    const block = (color,left,top,width,height) => {
      ctx.fillStyle = color
      ctx.beginPath()
      ctx.roundRect(left,top,width,height,4)
      ctx.fill()
      visible = true
    }
    if (node.matches("input,textarea,select,button,a,[role=button]")) {
      const button = node.matches("button,a,[role=button],input[type=submit],input[type=button]")
      block(node === document.activeElement ? "#007258" : button ? "#465669" : "#bac5d0",x,y,w,h)
      if (!button) block("#f4f7fa",x+3,y+3,Math.max(1,w-6),Math.max(1,h-6))
    } else {
      if (node.matches("main,header,aside,nav,section,form,article,table") || style.backgroundColor !== "rgba(0, 0, 0, 0)") {
        block("#edf1f5",x,y,w,h)
      }
      if (Array.from(node.childNodes).some(n => n.nodeType === 3 && n.textContent.trim().length)) {
        const heading = node.matches("h1,h2,h3")
        block(heading ? "#536375" : "#aab8c8",x,y+4,Math.min(w,heading?160:96),Math.min(h,heading?18:10))
      }
    }
  }
  if (!visible) return null
  const data = canvas.toDataURL("image/png").split(",")[1]
  return data.length <= 32768 ? {width:canvas.width,height:canvas.height,data} : null
})()
