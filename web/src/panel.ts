import { defineCustomElement } from 'vue'
import App from './App.vue'
import { fail } from './api'
export function registerPanel() {
  if (!customElements.get('qx-settings')) {
    customElements.define(
      'qx-settings',
      defineCustomElement(App, {
        configureApp(app) {
          app.config.errorHandler = fail
        },
      }),
    )
  }
}
