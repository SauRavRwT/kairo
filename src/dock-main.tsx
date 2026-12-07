import React from 'react'
import ReactDOM from 'react-dom/client'
import Dock from './Dock'
import { MotionPreferences } from './components/MotionPreferences'
import './Dock.css'
import './motion.css'

document.addEventListener('contextmenu', (e) => e.preventDefault());

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
  <React.StrictMode>
    <MotionPreferences>
      <Dock />
    </MotionPreferences>
  </React.StrictMode>,
)
