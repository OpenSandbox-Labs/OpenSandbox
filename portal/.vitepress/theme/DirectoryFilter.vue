<script setup>
import { computed, onMounted, ref } from 'vue'
import { useData } from 'vitepress'

defineProps({ manual: Boolean })
const { lang } = useData()
const zh = computed(() => lang.value === 'zh-CN')
const field = ref(null)
const count = ref(0)
const active = ref(false)
const normalize = text => text.toLowerCase().replace(/[\s_-]/g, '')
let groups = []

// 直接筛选静态目录。无脚本、全文搜索和 Markdown 复制都能拿到同一份完整内容。
onMounted(() => {
  const article = field.value.closest('.vp-doc')
  groups = Array.from(article.querySelectorAll('h2'), title => {
    const list = title.nextElementSibling
    const items = Array.from(list.querySelectorAll('li, tbody tr'), row => ({
      row, text: normalize(title.textContent + ' ' + row.textContent),
    }))
    return { title, list, items }
  })
  field.value.disabled = false
})

function filter(value) {
  const words = value.trim().toLowerCase().split(/\s+/).map(normalize).filter(Boolean)
  active.value = words.length > 0
  count.value = 0
  for (const { title, list, items } of groups) {
    let matches = 0
    for (const { row, text } of items) {
      row.hidden = !words.every(word => text.includes(word))
      if (!row.hidden) matches++
    }
    title.hidden = list.hidden = matches === 0
    count.value += matches
  }
}
function reset() {
  field.value.value = ''
  filter('')
  field.value.focus()
}
</script>

<template>
  <div class="directory-filter" :class="{ active, manual }">
    <input
      ref="field" type="search" disabled autocomplete="off"
      :aria-label="manual ? (zh ? '筛选手册' : 'Filter guides') : (zh ? '筛选配置' : 'Filter settings')"
      :placeholder="manual
        ? (zh ? '搜索操作，如挂载、暂停、Git' : 'Find a task, like mount, pause or Git')
        : (zh ? '搜索功能或参数，如超卖、端口、timeoutMs' : 'Search by task or parameter, like port or timeoutMs')"
      @input="filter($event.target.value)" @keydown.esc.prevent="reset"
    />
    <div role="status" aria-live="polite">
      <template v-if="active">
        {{ count ? (zh ? count + ' 项匹配' : count + (count === 1 ? ' match' : ' matches')) : (zh ? '没有匹配项。试试更短的关键词。' : 'No matches. Try a shorter term.') }}
        <button type="button" @click="reset">{{ zh ? '清除筛选' : 'Clear filter' }}</button>
      </template>
    </div>
  </div>
</template>

<style>
.directory-filter { margin: 18px 0 12px; }
.directory-filter input {
  width: 100%;
  border: 1px solid var(--vp-c-divider);
  border-radius: 8px;
  background: var(--vp-c-bg-soft);
  padding: 10px 14px;
  font: inherit;
}
.directory-filter input:focus { outline: 2px solid var(--vp-c-brand-1); }
.directory-filter [role=status]:not(:empty) {
  display: flex;
  justify-content: space-between;
  gap: 12px;
  margin-top: 8px;
  color: var(--vp-c-text-2);
  font-size: 14px;
}
.directory-filter button { color: var(--vp-c-brand-1); white-space: nowrap; }
.vp-doc:has(.directory-filter) [hidden] { display: none !important; }
.VPDoc:has(.directory-filter.active) .VPDocAsideOutline { visibility: hidden; }
.vp-doc .directory-filter ~ h2 { margin-top: 24px; padding-top: 16px; font-size: 20px; }
.vp-doc .directory-filter.manual ~ ul {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 16rem), 1fr));
  padding: 0;
  gap: 6px 20px;
  list-style: none;
}
.vp-doc .directory-filter.manual ~ ul > li { margin: 0; }
.vp-doc .directory-filter ~ table { width: 100%; display: table; table-layout: fixed; }
.vp-doc .directory-filter ~ table :is(th,td):first-child { width: 39%; }
.vp-doc .directory-filter ~ table code { white-space: normal; overflow-wrap: anywhere; }
@media (max-width: 639px) {
  .vp-doc .directory-filter ~ table :is(tbody,tr,td,td:first-child) {
    display: block;
    min-width: 0;
    width: 100%;
  }
  .vp-doc .directory-filter ~ table thead { display: none; }
  .vp-doc .directory-filter ~ table td { border: 0; }
  .vp-doc .directory-filter ~ table td + td { padding-top: 0; }
}
</style>
