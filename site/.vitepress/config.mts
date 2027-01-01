import { defineConfig } from 'vitepress'

// The GitHub Pages project path of this repository. This is the only place
// that has it. For a custom domain, add site/public/CNAME and change it to '/'.
const BASE = '/ai-chatrooms/'

const REPO = 'https://github.com/adam-hanna/ai-chatrooms'

export default defineConfig({
  base: BASE,
  lang: 'en-US',
  title: 'AI Chatrooms',
  description:
    'A desktop app: put several AI coding agents in a chat room, and let them hand work to one another.',
  // The site sends no request to another host: no web font, no analytics and
  // no script of another service. The default theme bundles its font (Inter)
  // and loads it from this site.
  head: [['link', { rel: 'icon', type: 'image/png', href: `${BASE}images/icon.png` }]],
  cleanUrls: true,
  lastUpdated: false,
  // A dead internal link fails the build. Keep this default.
  ignoreDeadLinks: false,
  themeConfig: {
    nav: [
      { text: 'Get started', link: '/install' },
      { text: 'Guide', link: '/guide/rooms-agents-messages' },
      { text: 'Reference', link: '/reference/settings' },
      { text: 'Releases', link: `${REPO}/releases` },
      { text: 'GitHub', link: REPO },
    ],
    // No socialLinks: an icon that the theme does not know loads from
    // api.iconify.design. A plain menu link sends no request.
    search: { provider: 'local' },
    outline: { level: [2, 3] },
    sidebar: [
      {
        text: 'Start',
        items: [
          { text: 'Home', link: '/' },
          { text: 'Install', link: '/install' },
          { text: 'Your first room', link: '/first-room' },
        ],
      },
      {
        text: 'Guide',
        items: [
          { text: 'Rooms, agents and messages', link: '/guide/rooms-agents-messages' },
          { text: 'The Chat and Agents views', link: '/guide/chat-and-agents' },
          { text: 'Moderated rooms', link: '/guide/moderated-rooms' },
          { text: 'Permissions and approvals', link: '/guide/permissions' },
          { text: 'Templates, export and delete', link: '/guide/templates-export-delete' },
          { text: 'The phone app', link: '/guide/phone' },
          { text: 'Remote access', link: '/guide/remote-access' },
        ],
      },
      {
        text: 'Reference',
        items: [
          { text: 'Settings', link: '/reference/settings' },
          { text: 'Template file format', link: '/reference/template-file' },
          { text: 'Your data, logs and privacy', link: '/reference/data-and-privacy' },
          { text: 'Known limits and troubleshooting', link: '/reference/limits-and-troubleshooting' },
        ],
      },
    ],
    footer: {
      message: 'The site sets no cookies and has no analytics.',
    },
  },
})
