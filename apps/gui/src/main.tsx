import React, { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { App as AntdApp, ConfigProvider, Spin, theme } from "antd";
import zhCN from "antd/locale/zh_CN";
import "antd/dist/reset.css";
import "./styles.css";
import ObserverApp from "./App";
import MainApp from "./MainApp";
import { getStartupInfo } from "./ipc";

function Root() {
  const [mode, setMode] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    getStartupInfo()
      .then((info) => {
        if (!cancelled) {
          document.title = info.mode === "observer" ? "RShell 观察窗口" : "RShell";
          setMode(info.mode === "observer" ? "observer" : "main");
        }
      })
      .catch(() => {
        if (!cancelled) setMode("main");
      });
    return () => {
      cancelled = true;
    };
  }, []);
  if (mode === null) {
    return (
      <div style={{ height: "100vh", display: "flex", alignItems: "center", justifyContent: "center", background: "#0b1220" }}>
        <Spin />
      </div>
    );
  }
  if (mode === "observer") {
    return (
      <ConfigProvider
        locale={zhCN}
        theme={{
          algorithm: theme.darkAlgorithm,
          token: {
            colorPrimary: "#38bdf8",
            colorBgBase: "#0b1220",
            colorBgContainer: "#111a2e",
            colorBorder: "#24324a",
            borderRadius: 6,
            fontFamily: '"Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", system-ui, sans-serif',
          },
        }}
      >
        <AntdApp>
          <ObserverApp />
        </AntdApp>
      </ConfigProvider>
    );
  }
  return (
    <AntdApp>
      <MainApp />
    </AntdApp>
  );
}

createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
);
