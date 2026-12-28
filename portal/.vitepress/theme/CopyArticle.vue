<script setup>
import { computed, ref, watch } from 'vue'
import { useData, withBase } from 'vitepress'

const { page, lang } = useData()
const zh = computed(() => lang.value === 'zh-CN')
const path = computed(() => page.value.relativePath)
const url = computed(() => withBase('/markdown/' + path.value + '.txt'))
const state = ref('')
watch(path, () => { state.value = '' })

async function copy() {
  const source = url.value
  try {
    const response = await fetch(source)
    if (!response.ok) throw Error(response.status)
    const text = await response.text()
    // 慢网络下切换手册章节，避免把上一页的内容写入剪贴板。
    if (source !== url.value) return
    await navigator.clipboard.writeText(text)
    state.value = 'copied'
  } catch {
    if (source === url.value) state.value = 'link'
  }
}
</script>

<template>
  <div v-if="/^(zh\/)?manual\//.test(path)" class="copy-article">
    <a v-if="state === 'link'" :href="url" target="_blank" rel="noopener">
      {{ zh ? '打开 Markdown' : 'Open Markdown' }}
    </a>
    <button v-else type="button" aria-live="polite" @click="copy">
      {{ state === 'copied' ? (zh ? '已复制' : 'Copied') : (zh ? '复制全文' : 'Copy page') }}
    </button>
  </div>
</template>

<style scoped>
.copy-article {
  position: relative;
  z-index: 1;
  float: right;
  margin: 4px 0 8px 16px;
  color: var(--vp-c-text-2);
  font-size: 13px;
}
.copy-article button, .copy-article a {
  display: inline-block;
  padding: 2px 10px;
  border: 1px solid var(--vp-c-divider);
  border-radius: 6px;
}
.copy-article button:hover, .copy-article a:hover {
  color: var(--vp-c-brand-1);
  border-color: currentColor;
}
</style>
