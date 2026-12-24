import { defineCustomElement } from 'vue'
import App from './App.vue'
import { fail } from './api'
export function registerPanel() {
  if (!customElements.get('qx-utilities')) {
    customElements.define(
      'qx-utilities',
      defineCustomElement(App, {
        configureApp(app) {
          app.config.errorHandler = fail
        },
      }),
    )
  }
}
