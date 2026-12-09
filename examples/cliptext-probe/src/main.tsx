import { render } from '@gpuijs/core/react'
import React from 'react'

const box: React.CSSProperties = {
  width: 380,
  padding: 20,
  marginBottom: 12,
  fontSize: 34,
  fontWeight: 'bold',
}

function App() {
  return (
    <div style={{ padding: 16, background: '#222', height: '100vh' }}>
      <div style={{ ...box, backgroundImage: 'linear-gradient(90deg, #ff0000, #0000ff)', backgroundClip: 'text', color: 'transparent' }}>
        horizontal gradient
      </div>
      <div style={{ ...box, backgroundImage: 'linear-gradient(180deg, #00ff00, #ffff00)', backgroundClip: 'text', color: 'transparent' }}>
        vertical gradient
      </div>
      <div style={{ ...box, backgroundImage: 'linear-gradient(90deg, #ff00ff, #00ffff)', WebkitBackgroundClip: 'text', color: 'transparent' }}>
        webkit prefix
      </div>
      <div style={{ ...box, background: '#123456', color: '#ffffff' }}>
        solid control
      </div>
    </div>
  )
}

render(<App />)
