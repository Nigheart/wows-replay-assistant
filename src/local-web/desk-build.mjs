import {build} from 'vite'
import vue from '@vitejs/plugin-vue'
import fs from 'node:fs'
import path from 'node:path'
const entry=path.resolve('desk/entry.js')
const result=await build({configFile:false,publicDir:false,define:{'process.env.NODE_ENV':JSON.stringify('production')},plugins:[vue()],build:{write:false,lib:{entry,formats:['iife'],name:'Desk'},rollupOptions:{output:{inlineDynamicImports:true}}}})
for(const file of result[0].output){
 if(file.type==='chunk')fs.writeFileSync('dist/desk.js',file.code)
 else if(file.fileName.endsWith('.css'))fs.writeFileSync('dist/desk.css',file.source)
}
