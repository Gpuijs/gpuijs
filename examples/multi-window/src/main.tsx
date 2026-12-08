import { Window, app, render } from "@gpuijs/core/react"
import "./app.css"

const main = new Window({ width: 420, height: 280, title: "Main window" })
const palette = new Window({ width: 280, height: 360, title: "Palette" })

function Main() {
  return (
    <main className="flex h-full flex-col gap-3 p-6">
      <h1 className="text-xl font-semibold">Main window</h1>
      <p className="text-sm text-gray-600">Two native windows share this Bun sidecar, each with its own tree and input routing.</p>
      <button className="rounded bg-indigo-600 px-3 py-2 text-white" onClick={() => palette.focus()}>
        Focus palette
      </button>
    </main>
  )
}

function Palette() {
  return (
    <aside className="flex h-full flex-col gap-2 p-4">
      <h2 className="font-medium">Palette</h2>
      {["red", "orange", "green", "blue"].map((color) => (
        <button key={color} className="rounded border px-3 py-2 text-left capitalize" onClick={() => main.setTitle(`${color} selected`)}>
          {color}
        </button>
      ))}
      <button className="mt-auto text-sm text-gray-500" onClick={() => palette.close()}>
        Close this window
      </button>
    </aside>
  )
}

app.on("window-all-closed", () => app.quit())
render(<Main />, main)
render(<Palette />, palette)
