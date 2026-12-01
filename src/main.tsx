import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import Reminder from "./Reminder";
import "./styles.css";

const isReminder = new URLSearchParams(window.location.search).get("window") === "reminder";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    {isReminder ? <Reminder /> : <App />}
  </React.StrictMode>,
);
