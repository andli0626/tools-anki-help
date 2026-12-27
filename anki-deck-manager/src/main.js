import { createApp } from 'vue'
import App from './App.vue'
import './style.css'
import { initUiPrefs } from './uiPrefs'

initUiPrefs()
createApp(App).mount('#app')