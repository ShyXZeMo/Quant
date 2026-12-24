import { createApp } from 'vue'
import App from './App.vue'
import { fail } from './api'
import './styles/base.css'
import './styles/workspace.css'
import './styles/market.css'
import './styles/studio.css'
import './styles/mobile.css'

const app = createApp(App)
app.config.errorHandler = fail
window.addEventListener('unhandledrejection', (e) => {
  e.preventDefault()
  fail(e.reason)
})
app.mount('#app')
