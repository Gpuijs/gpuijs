import { render } from '@gpuijs/core/react';

const css = `
body { margin: 0; padding: 8px; background: #eee; font-size: 20px; }
p { margin: 0 0 6px 0; }
.sub { vertical-align: sub; color: red; }
.sup { vertical-align: super; color: blue; }
.mid { vertical-align: middle; color: green; }
.px { vertical-align: 6px; color: purple; }
.neg { vertical-align: -4px; color: orange; }
`;

function App() {
  return (
    <div>
      <style>{css}</style>
      <p>base<span className="sub">SUB</span>base<span className="sup">SUP</span>base</p>
      <p>base<span className="mid">MIDDLE</span>base<span className="px">PX6</span>base<span className="neg">NEG4</span>base</p>
    </div>
  );
}

render(<App />);
