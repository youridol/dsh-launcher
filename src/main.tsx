import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import LayoutFixture from "./layout-fixture";
import "./index.css";

// `?tc-fixture` 仅用于布局几何回归，渲染静态夹具而非主界面
const isFixture = window.location.search.includes("tc-fixture");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    {isFixture ? <LayoutFixture /> : <App />}
  </React.StrictMode>,
);
