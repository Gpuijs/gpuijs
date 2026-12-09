import { render } from '@gpuijs/core/react';

const css = `
body { margin: 0; padding: 8px; background: #eee; font-size: 16px; }
ul { margin: 0 0 8px 0; }
.color li::marker { color: red; }
.big li::marker { font-size: 24px; color: blue; }
.custom li::marker { content: "\\2192  "; color: green; }
ol.num li::marker { color: purple; font-weight: bold; }
`;

function App() {
  return (
    <div>
      <style>{css}</style>
      <ul className="color"><li>red bullet</li><li>red bullet 2</li></ul>
      <ul className="big"><li>big blue</li></ul>
      <ul className="custom"><li>arrow marker</li><li>arrow 2</li></ul>
      <ol className="num"><li>purple bold number</li><li>second</li></ol>
    </div>
  );
}

render(<App />);
