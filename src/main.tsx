import React from "react";
import ReactDOM from "react-dom/client";
import "@fontsource/inter/400.css";
import "@fontsource/inter/500.css";
import "@fontsource/inter/600.css";
import "@fontsource/inter/700.css";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/pixelify-sans/700.css";
import "./styles/globals.css";
import App from "./App";
import { GuardPopup } from "./components/GuardPopup";

// One bundle, two windows: the main one and the RAM guardian's popup (`#guard`).
const isGuard = window.location.hash === "#guard";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>{isGuard ? <GuardPopup /> : <App />}</React.StrictMode>,
);
