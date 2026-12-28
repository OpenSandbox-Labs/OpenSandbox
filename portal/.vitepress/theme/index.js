import DefaultTheme from 'vitepress/theme'
import './style.css'

import { h } from 'vue'
import CopyArticle from './CopyArticle.vue'

export default {
  extends: DefaultTheme,
  Layout: () => h(DefaultTheme.Layout, null, { 'doc-before': () => h(CopyArticle) }),
}
