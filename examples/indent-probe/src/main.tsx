import { render } from '@gpuijs/core/react';

const css = `
body { margin: 0; padding: 8px; background: #eee; font-size: 15px; }
p { margin: 0 0 8px 0; width: 260px; background: #fff; }
.indent { text-indent: 40px; }
.negative { text-indent: -20px; padding-left: 20px; }
.em { text-indent: 2em; }
.multi { text-indent: 40px; }
`;

function App() {
  return (
    <div>
      <style>{css}</style>
      <p>No indent reference text that wraps onto a second line for comparison purposes here.</p>
      <p className="indent">Indented forty pixels — this paragraph wraps onto a second line which should NOT be indented at all ever.</p>
      <p className="negative">Hanging indent negative twenty — wraps onto a second line that starts at the padding edge here.</p>
      <p className="em">Two em indent paragraph that also wraps onto another line to check the first line only rule.</p>
    </div>
  );
}

render(<App />);
