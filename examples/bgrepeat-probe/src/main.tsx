import { render } from '@gpuijs/core/react';

const css = `
body { margin: 0; padding: 8px; background: #eee; }
.box { width: 150px; height: 120px; border: 1px solid #333; margin-bottom: 8px; }
#norepeat { background: url(tile.png) no-repeat; }
#repeatx { background: url(tile.png) repeat-x; }
#repeat { background: url(tile.png) repeat; }
`;

function App() {
  return (
    <div>
      <style>{css}</style>
      <div className="box" id="norepeat"></div>
      <div className="box" id="repeatx"></div>
      <div className="box" id="repeat"></div>
    </div>
  );
}

render(<App />);
