import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronLeft, Copy, Check } from "lucide-react";
import { useT } from "../i18n";
import { setVisibleInterval } from "../hooks/visibleInterval";

interface PhoneStatus {
  connected: boolean;
  clientName: string | null;
  localIp: string;
  wsPort: number;
  httpPort: number;
  httpsPort: number;
  wssPort: number;
  pin: string;
}

interface Props {
  onBack: () => void;
}

export function PhoneView({ onBack }: Props) {
  const t = useT();
  const [status, setStatus] = useState<PhoneStatus | null>(null);
  const [copied, setCopied] = useState(false);

  const refresh = useCallback(() => {
    invoke<PhoneStatus>("get_phone_status").then(setStatus).catch(() => {});
  }, []);

  useEffect(() => {
    refresh();
    const timer = setVisibleInterval(refresh, 8000);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    const unConnected = listen("phone-connected", () => refresh());
    const unDisconnected = listen("phone-disconnected", () => refresh());
    return () => { unConnected.then(f => f()); unDisconnected.then(f => f()); };
  }, [refresh]);

  const url = status ? `https://${status.localIp}:${status.httpsPort}/connect` : "";

  const copyUrl = useCallback(async () => {
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch {}
  }, [url]);

  const disconnect = useCallback(() => {
    invoke("phone_disconnect").then(refresh).catch(() => {});
  }, [refresh]);

  return (
    <div className="cv-root">
      <div className="cv-header">
        <button className="cv-back" onClick={onBack}>
          <ChevronLeft size={16} />
        </button>
        <span className="cv-title">{t("phone.title")}</span>
      </div>

      <div className="cv-list">
        {status?.connected ? (
          <>
            <div className="cv-section">{t("phone.connected")}</div>
            <div className="cv-row connected">
              <span className="cv-name">{status.clientName ?? t("phone.title")}</span>
              <button className="cv-action danger" onClick={disconnect}>
                {t("phone.disconnect")}
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="cv-section">{t("phone.url")}</div>
            <div className="cv-row" style={{ gap: 6 }}>
              <span className="cv-name" style={{ fontFamily: "monospace", fontSize: 11 }}>{url || "…"}</span>
              <button className="cv-icon-btn" onClick={copyUrl} title={copied ? t("phone.copied") : t("phone.copy")}>
                {copied ? <Check size={12} /> : <Copy size={12} />}
              </button>
            </div>
            <div className="cv-hint" style={{ fontSize: 10, opacity: 0.5, padding: "2px 4px 6px" }}>
              {t("phone.instructions")} Accept the certificate warning on first visit.
            </div>

            <div className="cv-section">{t("phone.pin")}</div>
            <div className="cv-row" style={{ justifyContent: "center", padding: "10px 8px" }}>
              <span style={{
                display: "flex", gap: 6, fontFamily: "monospace",
                fontSize: 22, fontWeight: 700, letterSpacing: 2,
                color: "var(--kairo-text, rgba(255,255,255,0.9))",
              }}>
                {(status?.pin ?? "----").split("").map((ch, i) => (
                  <span key={ch + i} style={{
                    width: 28, height: 36, display: "flex", alignItems: "center", justifyContent: "center",
                    background: "var(--kairo-group-bg, rgba(255,255,255,0.08))",
                    borderRadius: 6,
                  }}>{ch}</span>
                ))}
              </span>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
