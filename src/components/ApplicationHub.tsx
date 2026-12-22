import { useState, useEffect, useMemo, useRef, useCallback } from "react";
import { motion, AnimatePresence } from "framer-motion";
import { invoke } from "@tauri-apps/api/core";
import { useT } from "../i18n";
import type { AppInfo } from "../Dock";
import { isSameApp, itemKey } from "../Dock";
import "./ApplicationHub.css";

// ── Category detection from app path/name ──
const CATEGORY_RULES: { id: string; test: RegExp }[] = [
  { id: "browser", test: /chrome|firefox|edge|brave|opera|vivaldi|safari|browser/i },
  { id: "dev", test: /visual studio|code|git|node|python|docker|terminal|powershell|cmd|wsl|postman|insomnia|jetbrains|intellij|pycharm|webstorm|android studio|xcode|sublime|notepad\+\+|vim|neovim|emacs/i },
  { id: "media", test: /spotify|vlc|music|video|media|player|itunes|groove|netflix|youtube|plex|obs|audacity|premiere|after effects|davinci|handbrake/i },
  { id: "creative", test: /photoshop|illustrator|figma|sketch|gimp|blender|paint|canva|inkscape|affinity|coreldraw|lightroom/i },
  { id: "productivity", test: /word|excel|powerpoint|outlook|onenote|notion|obsidian|evernote|todoist|trello|slack|teams|zoom|discord|telegram|whatsapp|signal|calendar|mail/i },
  { id: "gaming", test: /steam|epic|riot|battle\.net|origin|ea app|gog|xbox|game|minecraft|roblox|valorant|league|fortnite|nvidia geforce/i },
  { id: "system", test: /control panel|settings|task manager|registry|disk|defrag|system|device manager|services|event viewer|performance|resource monitor/i },
  { id: "files", test: /explorer|finder|7-zip|winrar|total commander|everything|files/i },
];

function detectCategory(app: AppInfo): string {
  const haystack = `${app.name} ${app.path}`;
  for (const rule of CATEGORY_RULES) {
    if (rule.test.test(haystack)) return rule.id;
  }
  return "other";
}

// ── Fuzzy search scoring ──
function fuzzyScore(query: string, text: string): number {
  const q = query.toLowerCase();
  const t = text.toLowerCase();
  if (t === q) return 100;
  if (t.startsWith(q)) return 90;
  if (t.includes(q)) return 70;
  // Character-level fuzzy
  let qi = 0;
  let consecutive = 0;
  let maxConsecutive = 0;
  let score = 0;
  for (let ti = 0; ti < t.length && qi < q.length; ti++) {
    if (t[ti] === q[qi]) {
      qi++;
      consecutive++;
      maxConsecutive = Math.max(maxConsecutive, consecutive);
      score += consecutive;
    } else {
      consecutive = 0;
    }
  }
  if (qi < q.length) return 0;
  return 30 + score + maxConsecutive * 5;
}

// ── Settings helpers ──
const FAVORITES_KEY = "kairo-hub-favorites";
const USAGE_KEY = "kairo-hub-usage";
const VIEW_KEY = "kairo-hub-view";

function loadJson<T>(key: string, fallback: T): T {
  try {
    const v = localStorage.getItem(key);
    return v ? JSON.parse(v) : fallback;
  } catch {
    return fallback;
  }
}

function saveJson(key: string, value: unknown) {
  localStorage.setItem(key, JSON.stringify(value));
  invoke("save_setting", { key, value: JSON.stringify(value) }).catch(() => {});
}

type ViewMode = "grid" | "list";
type SidebarTab = "all" | "favorites" | "recent" | "running" | string;

const CATEGORIES = ["all", "favorites", "recent", "running", "browser", "dev", "media", "creative", "productivity", "gaming", "system", "files", "other"] as const;

interface UsageEntry {
  count: number;
  last: number;
}

interface ApplicationHubProps {
  onClose: () => void;
  onAdd: (app: AppInfo) => void;
  containerRef: React.RefObject<HTMLDivElement | null>;
  scale: number;
  runningApps: AppInfo[];
  pinned: AppInfo[];
  bottom: number;
}

export function ApplicationHub({
  onClose,
  onAdd,
  containerRef,
  scale,
  runningApps,
  pinned,
  bottom,
}: ApplicationHubProps) {
  const t = useT();
  const [apps, setApps] = useState<AppInfo[]>([]);
  const [search, setSearch] = useState("");
  const [debouncedSearch, setDebouncedSearch] = useState("");
  const [loading, setLoading] = useState(true);
  const [listIcons, setListIcons] = useState<Record<string, string>>({});
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [activeTab, setActiveTab] = useState<SidebarTab>("all");
  const [viewMode, setViewMode] = useState<ViewMode>(() => loadJson(VIEW_KEY, "grid" as ViewMode));
  const [favorites, setFavorites] = useState<string[]>(() => loadJson(FAVORITES_KEY, [] as string[]));
  const [usage, setUsage] = useState<Record<string, UsageEntry>>(() => loadJson(USAGE_KEY, {} as Record<string, UsageEntry>));
  const [detailApp, setDetailApp] = useState<AppInfo | null>(null);

  const inputRef = useRef<HTMLInputElement>(null);
  const gridRef = useRef<HTMLDivElement>(null);
  const mountedRef = useRef(false);

  // Debounce search
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedSearch(search), 150);
    return () => clearTimeout(timer);
  }, [search]);

  // Focus input on mount
  useEffect(() => {
    invoke("set_window_keyboard_focus", { enabled: true })
      .catch(() => {})
      .finally(() => inputRef.current?.focus());
    return () => {
      invoke("set_window_keyboard_focus", { enabled: false }).catch(() => {});
    };
  }, []);

  // Reset selection when filters change
  useEffect(() => {
    setSelectedIndex(0);
  }, [debouncedSearch, activeTab]);

  // Load installed apps
  useEffect(() => {
    (async () => {
      try {
        const res = await invoke<AppInfo[]>("get_installed_apps");
        setApps(res.sort((a, b) => a.name.localeCompare(b.name)));
      } finally {
        setLoading(false);
      }
    })();
  }, []);

  // Category map
  const categoryMap = useMemo(() => {
    const map: Record<string, string> = {};
    for (const app of apps) {
      map[itemKey(app)] = detectCategory(app);
    }
    return map;
  }, [apps]);

  // Running apps that aren't pinned
  const runningSuggestions = useMemo(
    () => runningApps.filter((a) => a.path !== "start" && !pinned.some((p) => isSameApp(p, a))),
    [runningApps, pinned]
  );

  // Recently used (sorted by last used time, top 20)
  const recentApps = useMemo(() => {
    const entries = Object.entries(usage)
      .sort((a, b) => b[1].last - a[1].last)
      .slice(0, 20)
      .map(([key]) => key);
    return apps.filter((a) => entries.includes(itemKey(a)));
  }, [apps, usage]);

  // Filtered app list
  const filteredApps = useMemo(() => {
    let pool = apps.filter((a) => a.path !== "start");
    const s = debouncedSearch.trim().toLowerCase();

    if (s) {
      const scored = pool
        .map((app) => ({ app, score: fuzzyScore(s, app.name) }))
        .filter((x) => x.score > 0)
        .sort((a, b) => b.score - a.score);
      return scored.map((x) => x.app).slice(0, 60);
    }

    switch (activeTab) {
      case "all":
        return pool;
      case "favorites":
        return pool.filter((a) => favorites.includes(itemKey(a)));
      case "recent":
        return recentApps;
      case "running": {
        const runningKeys = new Set(runningSuggestions.map(itemKey));
        const runningPinnedKeys = new Set(
          runningApps.filter((a) => a.path !== "start").map(itemKey)
        );
        return pool.filter(
          (a) => runningKeys.has(itemKey(a)) || runningPinnedKeys.has(itemKey(a))
        );
      }
      default:
        return pool.filter((a) => categoryMap[itemKey(a)] === activeTab);
    }
  }, [apps, debouncedSearch, activeTab, favorites, recentApps, runningSuggestions, runningApps, categoryMap]);

  // Keep selection in range
  useEffect(() => {
    setSelectedIndex((i) => Math.min(i, Math.max(0, filteredApps.length - 1)));
  }, [filteredApps.length]);

  // Scroll selected into view on keyboard nav
  useEffect(() => {
    if (!mountedRef.current) {
      mountedRef.current = true;
      return;
    }
    if (!gridRef.current) return;
    const el = gridRef.current.querySelector(`[data-idx="${selectedIndex}"]`) as HTMLElement | null;
    if (el) el.scrollIntoView({ block: "nearest" });
  }, [selectedIndex]);

  // Toggle favorite
  const toggleFavorite = useCallback(
    (app: AppInfo) => {
      const key = itemKey(app);
      setFavorites((prev) => {
        const next = prev.includes(key) ? prev.filter((k) => k !== key) : [...prev, key];
        saveJson(FAVORITES_KEY, next);
        return next;
      });
    },
    []
  );

  // Record usage
  const recordUsage = useCallback((app: AppInfo) => {
    const key = itemKey(app);
    setUsage((prev) => {
      const entry = prev[key] || { count: 0, last: 0 };
      const next = { ...prev, [key]: { count: entry.count + 1, last: Date.now() } };
      saveJson(USAGE_KEY, next);
      return next;
    });
  }, []);

  // Launch app
  const launchApp = useCallback(
    (app: AppInfo) => {
      recordUsage(app);
      invoke("open_app", { appName: app.name, app: app.path, args: app.args ?? null }).catch(
        () => {}
      );
      onClose();
    },
    [onClose, recordUsage]
  );

  // Pin app to dock
  const pinApp = useCallback(
    (app: AppInfo) => {
      if (!pinned.some((p) => isSameApp(p, app))) {
        onAdd(app);
      }
      onClose();
    },
    [pinned, onAdd, onClose]
  );

  // Set view mode
  const setView = useCallback((mode: ViewMode) => {
    setViewMode(mode);
    saveJson(VIEW_KEY, mode);
  }, []);

  // Keyboard handling
  useEffect(() => {
    const cols = viewMode === "grid" ? 5 : 1;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (detailApp) {
          setDetailApp(null);
        } else {
          onClose();
        }
        return;
      }
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSelectedIndex((i) => Math.min(i + cols, filteredApps.length - 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setSelectedIndex((i) => Math.max(i - cols, 0));
      } else if (e.key === "ArrowRight" && viewMode === "grid") {
        e.preventDefault();
        setSelectedIndex((i) => Math.min(i + 1, filteredApps.length - 1));
      } else if (e.key === "ArrowLeft" && viewMode === "grid") {
        e.preventDefault();
        setSelectedIndex((i) => Math.max(i - 1, 0));
      } else if (e.key === "Enter") {
        e.preventDefault();
        const target = filteredApps[selectedIndex];
        if (target) launchApp(target);
      } else if (e.key === "Tab") {
        e.preventDefault();
        const target = filteredApps[selectedIndex];
        if (target) setDetailApp(target);
      }
    };
    const handleMouseDown = (e: MouseEvent) => {
      const popup = containerRef.current;
      if (popup && !popup.contains(e.target as Node)) {
        onClose();
      }
    };
    const handleBlur = () => onClose();

    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("blur", handleBlur);
    document.addEventListener("mousedown", handleMouseDown, true);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("blur", handleBlur);
      document.removeEventListener("mousedown", handleMouseDown, true);
    };
  }, [onClose, containerRef, filteredApps, selectedIndex, launchApp, detailApp, viewMode]);

  // Fetch icons for visible apps
  useEffect(() => {
    let active = true;
    const targets = filteredApps.slice(0, 40).filter((a) => !listIcons[a.path]);
    if (targets.length === 0) return;
    Promise.all(
      targets.map(async (app) => {
        try {
          const icon = await invoke<string | null>("get_app_icon", { path: app.path });
          return [app.path, icon] as const;
        } catch {
          return [app.path, null] as const;
        }
      })
    ).then((pairs) => {
      if (!active) return;
      const batch: Record<string, string> = {};
      for (const [path, icon] of pairs) if (icon) batch[path] = icon;
      if (Object.keys(batch).length > 0) setListIcons((prev) => ({ ...prev, ...batch }));
    });
    return () => {
      active = false;
    };
  }, [filteredApps, listIcons]);

  const isFavorite = (app: AppInfo) => favorites.includes(itemKey(app));
  const isRunning = (app: AppInfo) =>
    runningApps.some((r) => isSameApp(r, app));
  const isPinned = (app: AppInfo) => pinned.some((p) => isSameApp(p, app));

  // Count running apps and favorites for sidebar badges
  const runningCount = runningApps.filter((a) => a.path !== "start").length;
  const favCount = favorites.length;

  return (
    <div className="hub-anchor" style={{ zoom: scale, bottom }}>
      <motion.div
        ref={containerRef}
        className="hub-container"
        style={{ transformOrigin: "bottom center" }}
        initial={{ opacity: 0, scaleY: 0 }}
        animate={{ opacity: 1, scaleY: 1 }}
        exit={{ opacity: 0, scaleY: 0, transition: { duration: 0.16, ease: "easeIn" } }}
        transition={{
          opacity: { duration: 0.15 },
          scaleY: { type: "spring", stiffness: 300, damping: 28, mass: 0.9 },
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {/* ── Header ── */}
        <div className="hub-header">
          <div className="hub-search-row">
            <svg className="hub-search-icon" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="11" cy="11" r="8" />
              <line x1="21" y1="21" x2="16.65" y2="16.65" />
            </svg>
            <input
              ref={inputRef}
              type="text"
              className="hub-search-input"
              placeholder={t("hub.searchPlaceholder")}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            <kbd className="hub-kbd">Esc</kbd>
          </div>
          <div className="hub-view-toggle">
            <button
              className={`hub-view-btn ${viewMode === "grid" ? "active" : ""}`}
              onClick={() => setView("grid")}
              title={t("hub.gridView")}
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
                <rect x="3" y="3" width="7" height="7" rx="1.5" />
                <rect x="14" y="3" width="7" height="7" rx="1.5" />
                <rect x="3" y="14" width="7" height="7" rx="1.5" />
                <rect x="14" y="14" width="7" height="7" rx="1.5" />
              </svg>
            </button>
            <button
              className={`hub-view-btn ${viewMode === "list" ? "active" : ""}`}
              onClick={() => setView("list")}
              title={t("hub.listView")}
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
                <rect x="3" y="4" width="18" height="3" rx="1" />
                <rect x="3" y="10.5" width="18" height="3" rx="1" />
                <rect x="3" y="17" width="18" height="3" rx="1" />
              </svg>
            </button>
          </div>
        </div>

        <div className="hub-body">
          {/* ── Sidebar ── */}
          <nav className="hub-sidebar">
            {CATEGORIES.map((cat) => {
              const badge =
                cat === "running"
                  ? runningCount
                  : cat === "favorites"
                  ? favCount
                  : null;
              return (
                <button
                  key={cat}
                  className={`hub-sidebar-item ${activeTab === cat ? "active" : ""}`}
                  onClick={() => {
                    setActiveTab(cat);
                    setSearch("");
                  }}
                >
                  <span className="hub-sidebar-icon">{categoryIcon(cat)}</span>
                  <span className="hub-sidebar-label">{t(`hub.cat.${cat}`)}</span>
                  {badge != null && badge > 0 && (
                    <span className="hub-sidebar-badge">{badge}</span>
                  )}
                </button>
              );
            })}
          </nav>

          {/* ── Main content ── */}
          <div className="hub-main">
            {loading ? (
              <div className="hub-skeleton">
                {Array.from({ length: 12 }, (_, i) => (
                  <div className={`hub-skeleton-item ${viewMode}`} key={i}>
                    <div className="hub-skeleton-icon" />
                    <div className="hub-skeleton-text" />
                  </div>
                ))}
              </div>
            ) : filteredApps.length > 0 ? (
              <div className={`hub-grid hub-grid--${viewMode}`} ref={gridRef}>
                {filteredApps.map((app, idx) => (
                  <HubAppItem
                    key={`${app.path}::${app.name}`}
                    app={app}
                    idx={idx}
                    icon={listIcons[app.path]}
                    selected={idx === selectedIndex}
                    favorite={isFavorite(app)}
                    running={isRunning(app)}
                    pinned={isPinned(app)}
                    viewMode={viewMode}
                    onLaunch={launchApp}
                    onSelect={setSelectedIndex}
                    onDetail={setDetailApp}
                    onToggleFavorite={toggleFavorite}
                    onContextPin={pinApp}
                  />
                ))}
              </div>
            ) : (
              <div className="hub-empty">
                {debouncedSearch.trim()
                  ? t("hub.noResults")
                  : t("hub.emptyHint")}
              </div>
            )}
          </div>

          {/* ── Detail panel ── */}
          <AnimatePresence>
            {detailApp && (
              <motion.div
                className="hub-detail"
                initial={{ opacity: 0, x: 20 }}
                animate={{ opacity: 1, x: 0 }}
                exit={{ opacity: 0, x: 20 }}
                transition={{ duration: 0.15 }}
              >
                <button
                  className="hub-detail-close"
                  onClick={() => setDetailApp(null)}
                >
                  <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round">
                    <line x1="18" y1="6" x2="6" y2="18" />
                    <line x1="6" y1="6" x2="18" y2="18" />
                  </svg>
                </button>
                <div className="hub-detail-icon">
                  {listIcons[detailApp.path] ? (
                    <img src={listIcons[detailApp.path]} alt="" decoding="async" draggable={false} />
                  ) : (
                    <span className="hub-detail-initial">{detailApp.name[0]}</span>
                  )}
                </div>
                <div className="hub-detail-name">{detailApp.name}</div>
                <div className="hub-detail-path" title={detailApp.path}>{detailApp.path}</div>
                <div className="hub-detail-tags">
                  {isRunning(detailApp) && (
                    <span className="hub-tag hub-tag--running">{t("hub.running")}</span>
                  )}
                  {isPinned(detailApp) && (
                    <span className="hub-tag hub-tag--pinned">{t("hub.pinned")}</span>
                  )}
                  {isFavorite(detailApp) && (
                    <span className="hub-tag hub-tag--fav">{t("hub.favorite")}</span>
                  )}
                </div>
                <div className="hub-detail-actions">
                  <button className="hub-detail-btn hub-detail-btn--launch" onClick={() => launchApp(detailApp)}>
                    {t("hub.launch")}
                  </button>
                  <button className="hub-detail-btn" onClick={() => toggleFavorite(detailApp)}>
                    {isFavorite(detailApp) ? t("hub.unfavorite") : t("hub.addFavorite")}
                  </button>
                  {!isPinned(detailApp) && (
                    <button className="hub-detail-btn" onClick={() => pinApp(detailApp)}>
                      {t("hub.pinToDock")}
                    </button>
                  )}
                  <button
                    className="hub-detail-btn"
                    onClick={() => {
                      invoke("open_file_location", { path: detailApp.path }).catch(() => {});
                    }}
                  >
                    {t("hub.openLocation")}
                  </button>
                  <button
                    className="hub-detail-btn"
                    onClick={() => {
                      invoke("run_as_admin", { path: detailApp.path, args: detailApp.args ?? null }).catch(() => {});
                      onClose();
                    }}
                  >
                    {t("hub.runAsAdmin")}
                  </button>
                </div>
              </motion.div>
            )}
          </AnimatePresence>
        </div>
      </motion.div>
    </div>
  );
}

// ── Individual app item ──
interface HubAppItemProps {
  app: AppInfo;
  idx: number;
  icon: string | undefined;
  selected: boolean;
  favorite: boolean;
  running: boolean;
  pinned: boolean;
  viewMode: ViewMode;
  onLaunch: (app: AppInfo) => void;
  onSelect: (idx: number) => void;
  onDetail: (app: AppInfo) => void;
  onToggleFavorite: (app: AppInfo) => void;
  onContextPin: (app: AppInfo) => void;
}

function HubAppItem({
  app,
  idx,
  icon,
  selected,
  favorite,
  running,
  pinned,
  viewMode,
  onLaunch,
  onSelect,
  onDetail,
  onToggleFavorite,
  onContextPin,
}: HubAppItemProps) {
  const t = useT();
  const [showCtx, setShowCtx] = useState(false);

  return (
    <div
      data-idx={idx}
      className={`hub-app hub-app--${viewMode}${selected ? " selected" : ""}${running ? " is-running" : ""}`}
      onClick={() => onLaunch(app)}
      onMouseEnter={() => onSelect(idx)}
      onContextMenu={(e) => {
        e.preventDefault();
        setShowCtx((v) => !v);
      }}
    >
      <div className={`hub-app-icon hub-app-icon--${viewMode}`}>
        {icon ? (
          <img
            src={icon}
            alt=""
            decoding="async"
            draggable={false}
            style={{ opacity: 0 }}
            onLoad={(e) => {
              e.currentTarget.style.opacity = "1";
            }}
          />
        ) : (
          <span className="hub-app-initial">{app.name[0]}</span>
        )}
        {running && <span className="hub-app-running-dot" />}
      </div>
      <span className="hub-app-name">{app.name}</span>
      {favorite && <span className="hub-app-fav-star" title={t("hub.favorite")}>&#9733;</span>}

      {/* Mini context menu */}
      <AnimatePresence>
        {showCtx && (
          <motion.div
            className="hub-app-ctx"
            initial={{ opacity: 0, scale: 0.9 }}
            animate={{ opacity: 1, scale: 1 }}
            exit={{ opacity: 0, scale: 0.9 }}
            transition={{ duration: 0.1 }}
            onClick={(e) => e.stopPropagation()}
            onMouseLeave={() => setShowCtx(false)}
          >
            <button onClick={() => { onLaunch(app); setShowCtx(false); }}>{t("hub.launch")}</button>
            <button onClick={() => { onDetail(app); setShowCtx(false); }}>{t("hub.details")}</button>
            <button onClick={() => { onToggleFavorite(app); setShowCtx(false); }}>
              {favorite ? t("hub.unfavorite") : t("hub.addFavorite")}
            </button>
            {!pinned && (
              <button onClick={() => { onContextPin(app); setShowCtx(false); }}>{t("hub.pinToDock")}</button>
            )}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

// ── Category icons (inline SVG for perf) ──
function categoryIcon(cat: string) {
  switch (cat) {
    case "all":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
          <rect x="3" y="3" width="7" height="7" rx="1.5" />
          <rect x="14" y="3" width="7" height="7" rx="1.5" />
          <rect x="3" y="14" width="7" height="7" rx="1.5" />
          <rect x="14" y="14" width="7" height="7" rx="1.5" />
        </svg>
      );
    case "favorites":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
          <path d="M12 2l3.09 6.26L22 9.27l-5 4.87L18.18 22 12 18.56 5.82 22 7 14.14l-5-4.87 6.91-1.01z" />
        </svg>
      );
    case "recent":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <circle cx="12" cy="12" r="10" />
          <polyline points="12 6 12 12 16 14" />
        </svg>
      );
    case "running":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
          <circle cx="12" cy="12" r="6" />
        </svg>
      );
    case "browser":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <circle cx="12" cy="12" r="10" />
          <line x1="2" y1="12" x2="22" y2="12" />
          <path d="M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z" />
        </svg>
      );
    case "dev":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <polyline points="16 18 22 12 16 6" />
          <polyline points="8 6 2 12 8 18" />
        </svg>
      );
    case "media":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor">
          <polygon points="5 3 19 12 5 21 5 3" />
        </svg>
      );
    case "creative":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <path d="M12 19l7-7 3 3-7 7-3-3z" />
          <path d="M18 13l-1.5-7.5L2 2l3.5 14.5L13 18l5-5z" />
          <path d="M2 2l7.586 7.586" />
          <circle cx="11" cy="11" r="2" />
        </svg>
      );
    case "productivity":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <rect x="2" y="3" width="20" height="14" rx="2" />
          <line x1="8" y1="21" x2="16" y2="21" />
          <line x1="12" y1="17" x2="12" y2="21" />
        </svg>
      );
    case "gaming":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <line x1="6" y1="12" x2="10" y2="12" />
          <line x1="8" y1="10" x2="8" y2="14" />
          <line x1="15" y1="13" x2="15.01" y2="13" />
          <line x1="18" y1="11" x2="18.01" y2="11" />
          <path d="M17.32 5H6.68a4 4 0 0 0-3.978 3.59c-.006.052-.01.101-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.544-.604-6.584-.685-7.258-.007-.05-.011-.1-.017-.151A4 4 0 0 0 17.32 5z" />
        </svg>
      );
    case "system":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z" />
        </svg>
      );
    case "files":
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
        </svg>
      );
    default:
      return (
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
          <circle cx="12" cy="12" r="10" />
          <line x1="12" y1="8" x2="12" y2="12" />
          <line x1="12" y1="16" x2="12.01" y2="16" />
        </svg>
      );
  }
}
