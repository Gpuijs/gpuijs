import { useRef, useState } from "react"

export function App() {
  return (
    <div className="flex flex-col gap-6 p-6 text-sm text-neutral-900">
      <DetailsCard />
      <DialogCard />
      <SortableCard />
    </div>
  )
}

// In-app HTML5 drag and drop: a sortable list. Each row is `draggable`; `dragstart`
// fills the transfer, `dragover` on a row cancels (allowing the drop) and marks the
// insertion point, and `drop` reorders. Escape cancels, and no click follows a drag.
function SortableCard() {
  const [items, setItems] = useState(["Alpha", "Beta", "Gamma", "Delta"])
  const [over, setOver] = useState<number | null>(null)
  const [log, setLog] = useState<string[]>([])
  const note = (line: string) => setLog((l) => [line, ...l].slice(0, 3))

  const dropAt = (name: string, index: number) => {
    setItems((list) => {
      const from = list.indexOf(name)
      if (from < 0) return list
      const next = list.filter((x) => x !== name)
      // `index` counts rows before the dragged one left: dropping below it lands after.
      next.splice(from < index ? index - 1 : index, 0, name)
      return next
    })
    note(`drop: ${name} -> ${index}`)
  }

  return (
    <section className="flex flex-col gap-3 rounded-lg border border-neutral-300 bg-white p-4">
      <h2 className="text-base font-semibold">Sortable list (HTML5 drag and drop)</h2>
      <ul
        className="flex flex-col"
        onDragOver={(e) => {
          // The list's empty tail accepts a drop at the end, like a row does.
          e.preventDefault()
          e.dataTransfer.dropEffect = "move"
        }}
        onDrop={(e) => {
          // A drop on a row bubbles here after the row's own handler: only the tail is ours.
          if (e.target !== e.currentTarget) return
          e.preventDefault()
          dropAt(e.dataTransfer.getData("text/plain"), items.length)
        }}
      >
        {items.map((name, i) => (
          <li
            key={name}
            draggable
            className={`cursor-grab rounded border border-neutral-200 px-3 py-2 ${over === i ? "border-t-2 border-t-blue-600" : ""}`}
            onDragStart={(e) => {
              e.dataTransfer.setData("text/plain", name)
              e.dataTransfer.effectAllowed = "move"
              note(`dragstart: ${name}`)
            }}
            onDragOver={(e) => {
              e.preventDefault()
              e.dataTransfer.dropEffect = "move"
              setOver(i)
            }}
            onDragLeave={() => setOver((o) => (o === i ? null : o))}
            onDrop={(e) => {
              e.preventDefault()
              dropAt(e.dataTransfer.getData("text/plain"), i)
              setOver(null)
            }}
            onDragEnd={() => {
              setOver(null)
              note("dragend")
            }}
          >
            {name}
          </li>
        ))}
      </ul>
      <div className="font-mono text-xs text-neutral-500">{log.join(" · ")}</div>
      <p className="text-neutral-500">Drag a row onto another (or below the list) to reorder it.</p>
    </section>
  )
}

// Native disclosure: one alone, and an accordion of details sharing a `name`.
function DetailsCard() {
  const [log, setLog] = useState<string[]>([])
  const note = (line: string) => setLog((l) => [line, ...l].slice(0, 4))
  return (
    <section className="flex flex-col gap-3 rounded-lg border border-neutral-300 bg-white p-4">
      <h2 className="text-base font-semibold">Details</h2>
      <details onToggle={(e) => note(`alone: ${e.currentTarget.open ? "open" : "closed"}`)}>
        <summary>What is gpuijs?</summary>
        <p className="mt-2 text-neutral-600">React apps rendered natively by GPUI.</p>
      </details>
      {["Shipping", "Returns", "Warranty"].map((title) => (
        <details key={title} name="faq" className="rounded border border-neutral-200 px-3 py-2" onToggle={(e) => e.currentTarget.open && note(`faq: ${title}`)}>
          <summary className="font-medium">{title}</summary>
          <p className="mt-2 text-neutral-600">Everything about {title.toLowerCase()}. Opening another section closes this one.</p>
        </details>
      ))}
      <div className="font-mono text-xs text-neutral-500">{log.join(" · ")}</div>
    </section>
  )
}

// A non-modal dialog, and a modal one with a styled backdrop and `<form method="dialog">`.
function DialogCard() {
  const modal = useRef<HTMLDialogElement>(null)
  const panel = useRef<HTMLDialogElement>(null)
  const [result, setResult] = useState("")
  return (
    <section className="flex flex-col gap-3 rounded-lg border border-neutral-300 bg-white p-4">
      <h2 className="text-base font-semibold">Dialog</h2>
      <div className="flex gap-2">
        <button className="rounded bg-neutral-900 px-3 py-1.5 text-white" onClick={() => modal.current!.showModal()}>
          showModal()
        </button>
        <button className="rounded border border-neutral-300 px-3 py-1.5" onClick={() => (panel.current!.open ? panel.current!.close() : panel.current!.show())}>
          show() / close()
        </button>
        <span className="self-center font-mono text-xs text-neutral-500">returnValue: {result || "—"}</span>
      </div>
      <dialog ref={panel} className="relative mt-2 rounded border border-neutral-300 p-3">
        A non-modal dialog, in place. The page stays usable.
      </dialog>
      <dialog
        ref={modal}
        className="w-80 rounded-xl border-0 p-5 shadow-xl backdrop:bg-black/50"
        onClose={() => setResult(modal.current!.returnValue)}
        // Clicks on the backdrop are the dialog's own: close on a click outside its box.
        onClick={(e) => e.target === modal.current && modal.current!.close("backdrop")}
      >
        <form method="dialog" className="flex flex-col gap-3">
          <h3 className="text-base font-semibold">Delete project?</h3>
          <p className="text-neutral-600">Escape, a click outside, or a button closes this.</p>
          <input className="rounded border border-neutral-300 px-2 py-1" placeholder="Focused when opened" />
          <div className="flex justify-end gap-2">
            <button value="cancel" className="rounded border border-neutral-300 px-3 py-1.5">Cancel</button>
            <button value="delete" className="rounded bg-red-600 px-3 py-1.5 text-white">Delete</button>
          </div>
        </form>
      </dialog>
    </section>
  )
}
