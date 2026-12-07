import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { MotionPreferences } from "./components/MotionPreferences";
import "./motion.css";

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <MotionPreferences>
      <App />
    </MotionPreferences>
  </React.StrictMode>,
);
