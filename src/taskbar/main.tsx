import React from "react";
import ReactDOM from "react-dom/client";
import "../theme.css";
import "./strip.css";
import { initLang } from "../i18n";
import { Strip } from "./Strip";

initLang();
ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Strip />
  </React.StrictMode>,
);
