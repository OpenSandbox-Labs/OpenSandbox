import { defineConfig } from 'vitepress'
import { readFileSync } from 'node:fs'
import sidebar from './navigation.json'

// 文档和发布物共用运行时版本，避免导航跨版本后仍显示旧标签。
const version = 'v' + readFileSync(new URL('../../Cargo.toml', import.meta.url), 'utf8')
  .match(/^version = "([0-9.]+)"/m)[1]
const repo = 'https://github.com/OpenSandbox-Labs/OpenSandbox'
function locale(zh) {
  const root = zh ? '/zh/' : '/'
  return {
    label: zh ? '简体中文' : 'English',
    lang: zh ? 'zh-CN' : 'en-US',
    themeConfig: {
      nav: [
        { text: zh ? '文档' : 'Docs', link: root },
        {
          text: zh ? '用户手册' : 'User guide',
          link: root + 'manual/',
        },
        { text: zh ? '配置' : 'Configuration', link: root + 'configuration/' },
        { text: zh ? '技术文档' : 'Architecture', link: root + 'architecture/' },
        { text: zh ? '运维' : 'Operations', link: root + 'operations/' },
        {
          text: version,
          items: [
            { text: version + (zh ? ' · 当前版本' : ' · Current'), link: root },
            {
              text: zh ? 'v1.8.0 · 归档' : 'v1.8.0 · Archive',
              link: repo + '/tree/v1.8.0/docs' + (zh ? '/README.zh-CN.md' : ''),
            },
            {
              text: zh ? 'v1.1 · 归档' : 'v1.1 · Archive',
              link: repo + '/tree/v1.1/docs' + (zh ? '/README.zh-CN.md' : ''),
            },
          ],
        },
      ],
      editLink: {
        pattern: (page) =>
          'https://github.com/OpenSandbox-Labs/OpenSandbox/edit/main/' +
          page.frontmatter.source,
        text: zh ? '在 GitHub 上编辑此页' : 'Edit this page on GitHub',
      },
      outline: { level: [2, 3], label: zh ? '本页目录' : 'On this page' },
      ...(zh
        ? {
            docFooter: { prev: '上一篇', next: '下一篇' },
            sidebarMenuLabel: '目录',
            returnToTopLabel: '回到顶部',
            darkModeSwitchLabel: '外观',
            langMenuLabel: '切换语言',
          }
        : {}),
    },
  }
}
export default defineConfig({
  title: 'OpenSandbox',
  base: '/OpenSandbox/docs/',
  srcDir: 'generated',
  locales: { root: locale(false), zh: locale(true) },
  head: [['link', { rel: 'icon', href: '/OpenSandbox/docs/logo.svg' }]],
  themeConfig: {
    logo: '/logo.svg',
    sidebar,
    socialLinks: [{ icon: 'github', link: repo }],
    search: {
      provider: 'local',
      options: {
        // 中英文索引和查询使用相同的分词逻辑，支持中文词组命中长句。
        miniSearch: {
          options: {
            tokenize: (value) =>
              Array.from(
                new Intl.Segmenter('zh', { granularity: 'word' }).segment(
                  value,
                ),
              )
                .filter((word) => word.isWordLike)
                .map((word) => word.segment),
          },
        },
        locales: {
          zh: {
            translations: {
              button: { buttonText: '搜索文档', buttonAriaLabel: '搜索文档' },
              modal: {
                noResultsText: '没有找到结果',
                resetButtonTitle: '清除搜索',
                footer: {
                  selectText: '选择',
                  navigateText: '切换',
                  closeText: '关闭',
                },
              },
            },
          },
        },
      },
    },
  },
})
