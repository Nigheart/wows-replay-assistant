import {createApp} from 'vue'
import App from './App.vue'
import './style.css'
// 未收录的舰船或图标保留文本，避免出现破图。
document.addEventListener('error',event=>{
 const img=event.target
 if(img instanceof HTMLImageElement&&img.getAttribute('src')?.startsWith('/game/'))img.hidden=true
},true)
document.addEventListener('load',event=>{
 const img=event.target
 if(img instanceof HTMLImageElement&&img.getAttribute('src')?.startsWith('/game/'))img.hidden=false
},true)
createApp(App).mount('#app')
