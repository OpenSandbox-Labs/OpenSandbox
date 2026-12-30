import DefaultTheme from 'vitepress/theme'
import './style.css'

import { h } from 'vue'
import CopyArticle from './CopyArticle.vue'
import DirectoryFilter from './DirectoryFilter.vue'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('DirectoryFilter', DirectoryFilter)
  },
  Layout: () => h(DefaultTheme.Layout, null, { 'doc-before': () => h(CopyArticle) }),
}
