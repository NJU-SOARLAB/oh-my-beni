import { defineConfig } from 'vitepress';
import { withMermaid } from 'vitepress-plugin-mermaid';
import fs from 'node:fs';

const SITE_BASE = process.env.SITE_BASE || '/oh-my-beni/';
const BASE = process.env.DOCS_BASE || `${SITE_BASE}docs/`;
const coverage = JSON.parse(fs.readFileSync(new URL('../coverage.json', import.meta.url), 'utf8'));

const figures = base => md => {
  md.core.ruler.push('sd_figures', state => {
    const tokens = state.tokens;
    for (let i = 0; i + 2 < tokens.length; i++) {
      if (tokens[i].type !== 'paragraph_open' || tokens[i + 1].type !== 'inline' || tokens[i + 2].type !== 'paragraph_close') continue;
      const children = tokens[i + 1].children.filter(c => !(c.type === 'text' && !c.content.trim()) && c.type !== 'softbreak');
      if (children.length !== 1 || children[0].type !== 'image') continue;
      const image = children[0];
      const alt = image.children.map(c => c.content).join('');
      tokens[i].tag = tokens[i + 2].tag = 'figure';
      tokens[i].attrSet('class', 'sd-figure');
      const src = image.attrGet('src') || '';
      const open = new state.Token('html_inline', '', 0);
      open.content = `<a href="${md.utils.escapeHtml(src.startsWith('/') ? base + src.slice(1) : src)}" target="_blank" rel="noopener" aria-haspopup="dialog">`;
      const close = new state.Token('html_inline', '', 0);
      close.content = '</a>' + (alt ? `<figcaption>${md.utils.escapeHtml(alt)}</figcaption>` : '');
      tokens[i + 1].children = [open, image, close];
    }
  });
};

const sections = {
  guide: { zh: '教程 · 怎么用', en: 'Guides · How to Use' },
  reference: { zh: '说明 · 设计与原理', en: 'Reference · Architecture & Internals' },
  spec: { zh: '规范 · 接口与契约', en: 'Specifications & Contracts' },
};

const sidebarFor = (lang, prefix) =>
  Object.entries(sections)
    .map(([section, label]) => {
      const items = Object.entries(coverage)
        .filter(([, info]) => info.section === section)
        .map(([key, info]) => ({ text: info[`title_${lang}`] || key, link: `${prefix}/${key}` }));
      return items.length ? { text: label[lang], collapsed: false, items } : null;
    })
    .filter(Boolean);

export default withMermaid(defineConfig({
  title: 'OhMyBeni',
  description: 'Cross-Platform Rust Stack, Voice Companion, 3D Digital Twin, Embodied Agent & Native ROS 2 Bridge for Mondo Beni',
  base: BASE,
  lang: 'zh-CN',
  lastUpdated: false,
  cleanUrls: false,
  head: [
    ['link', { rel: 'icon', type: 'image/png', href: `${BASE}favicon.png` }],
  ],
  locales: {
    root: {
      label: '简体中文',
      lang: 'zh-CN',
      themeConfig: {
        outline: { label: '本页目录', level: [2, 3] },
        sidebar: sidebarFor('zh', ''),
        nav: [
          { text: '项目主页', link: `${SITE_BASE}zh/`, target: '_self' },
          { text: '安装与构建', link: '/guide/apps' },
          { text: 'macOS Release (v0.1.1)', link: 'https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest' },
          { text: '真机 Bring-up', link: '/guide/quickstart' },
          { text: 'ROS 2 指南', link: '/guide/ros2' },
          { text: '系统架构', link: '/reference/architecture' },
          { text: '协议与 RFC', link: '/spec/adr-and-protocol' },
        ],
        docFooter: { prev: '上一页', next: '下一页' },
        darkModeSwitchLabel: '外观',
        returnToTopLabel: '回到顶部',
        sidebarMenuLabel: '目录',
      },
    },
    en: {
      label: 'English',
      lang: 'en-US',
      themeConfig: {
        outline: { label: 'On this page', level: [2, 3] },
        sidebar: sidebarFor('en', '/en'),
        nav: [
          { text: 'Project Home', link: `${SITE_BASE}`, target: '_self' },
          { text: 'Install & Build', link: '/en/guide/apps' },
          { text: 'macOS Release (v0.1.1)', link: 'https://github.com/NJU-SOARLAB/oh-my-beni/releases/latest' },
          { text: 'Bring-Up', link: '/en/guide/quickstart' },
          { text: 'ROS 2 Guide', link: '/en/guide/ros2' },
          { text: 'Architecture', link: '/en/reference/architecture' },
          { text: 'Specs & RFC', link: '/en/spec/adr-and-protocol' },
        ],
      },
    },
  },
  themeConfig: {
    logo: '/logo.png',
    siteTitle: 'OhMyBeni',
    socialLinks: [
      { icon: 'github', link: 'https://github.com/NJU-SOARLAB/oh-my-beni' },
    ],
    search: {
      provider: 'local',
      options: {
        miniSearch: {
          options: {
            tokenize: text =>
              Array.from(new Intl.Segmenter('zh', { granularity: 'word' }).segment(text))
                .filter(x => x.isWordLike)
                .map(x => x.segment),
          },
        },
      },
    },
    footer: {
      message: 'LGPL-3.0-or-later License · SOARLAB, Nanjing University',
      copyright: 'Copyright © 2026 SOARLAB · soar-lab.org/oh-my-beni',
    },
  },
  markdown: {
    math: true,
    theme: { light: 'github-light', dark: 'github-dark' },
    image: { lazyLoading: true },
    config: md => md.use(figures(BASE)),
  },
  mermaid: { securityLevel: 'strict' },
  mermaidPlugin: { class: 'mermaid sd-mermaid' },
}));
