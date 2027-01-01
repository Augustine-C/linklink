import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowRight,
  ArrowUpCircle,
  ChevronDown,
  ChevronUp,
  Database,
  GitFork,
  LayoutGrid,
  LocateFixed,
  Monitor,
  Moon,
  Sun,
  Network,
  Search,
  Settings,
  Sparkles,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { shouldShowEmptyImportPrompt } from './emptyPrompt';
import { DetailCard } from './components/DetailCard';
import { Dreaming, withInsights, type Insight } from './components/Dreaming';
import { GraphCanvas } from './components/GraphCanvas';
import { ImportModal } from './components/ImportModal';
import { ListView } from './components/ListView';
import { SettingsModal, SettingsSection } from './components/SettingsModal';
import { QueueProgressPill, useQueueSync } from './components/QueueProgress';
import { ChainLayoutMode, cycleThemePref, getCanvasTheme, PaletteId, setChainLayout, setThemePref, ThemePref, useTheme } from './theme';
import {
  GraphData,
  GraphEdge,
  GraphNode,
  GraphQueryResult,
  HealthResponse,
  KIND_META,
  MemoryDetailResponse,
  MemoryKind,
  UpdateState,
} from './types';

const DEMO_SAMPLE_QUERIES = [
  '构建卡住怎么解决',
  'static runtime',
  'SSE 流式解析坑',
];

export default function App() {
  const [viewMode, setViewMode] = useState<'graph' | 'list'>('graph');
  const [demoMode, setDemoMode] = useState<boolean>(() => {
    const params = new URLSearchParams(window.location.search);
    if (params.get('demo') === '1' || params.get('demo') === 'true') return true;
    return localStorage.getItem('linklink_demo_mode') === '1';
  });
  const [query, setQuery] = useState<string>(() => {
    const params = new URLSearchParams(window.location.search);
    return params.get('q') || '';
  });

  const [graph, setGraph] = useState<GraphData>({
    nodes: [],
    edges: [],
    projects: [],
    demo: false,
  });
  const [queryResult, setQueryResult] = useState<GraphQueryResult | null>(null);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [detail, setDetail] = useState<MemoryDetailResponse | null>(null);
  const [kindFilter, setKindFilter] = useState<MemoryKind | null>(null);
  const [semanticOnly, setSemanticOnly] = useState(false);
  const graphRequest = useRef(0);
  const chainRequest = useRef(0);
  const [projectFilter, setProjectFilter] = useState<string | null>(null);
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateState | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [graphLoaded, setGraphLoaded] = useState(false);
  const [backendDown, setBackendDown] = useState(() => Boolean((window as unknown as { __linklinkBackendDown?: boolean }).__linklinkBackendDown));
  const [dreamFocus,setDreamFocus] = useState<string|null>(null);
  const [topics,setTopics] = useState<Insight[]|null>(null);
  const canvasGraph=useMemo(()=>topics&&!demoMode&&!semanticOnly?withInsights(graph,topics):graph,[graph,topics,demoMode,semanticOnly]);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [controlsExpanded, setControlsExpanded] = useState(false);
  const controlsRef = useRef<HTMLDivElement | null>(null);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>('model');
  const openSettings = (next: SettingsSection = 'model') => {
    setSettingsSection(next);
    setSettingsOpen(true);
  };
  const [cameraAction, setCameraAction] = useState<{
    type: 'fit' | 'zoom_in' | 'zoom_out';
    seq: number;
  } | null>(null);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const headerRef = useRef<HTMLElement | null>(null);
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const [headerLayout, setHeaderLayout] = useState({ searchWidth: 576, stacked: false });

  useLayoutEffect(() => {
    const header = headerRef.current;
    const toolbar = toolbarRef.current;
    if (!header || !toolbar) return;
    const update = () => {
      const available = header.clientWidth - 2 * (toolbar.getBoundingClientRect().width + 12);
      const stacked = available < 320;
      const searchWidth = stacked ? Math.min(576, header.clientWidth) : Math.min(576, available);
      setHeaderLayout((prev) =>
        prev.searchWidth === searchWidth && prev.stacked === stacked
          ? prev
          : { searchWidth, stacked }
      );
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(header);
    observer.observe(toolbar);
    return () => observer.disconnect();
  }, []);

  const toggleDemo = useCallback((next: boolean) => {
    setDemoMode(next);
    localStorage.setItem('linklink_demo_mode', next ? '1' : '0');
    setSelectedNodeId(null);
    setDetail(null);
    setQueryResult(null);
    setProjectFilter(null);
  }, []);

  const fetchHealth = useCallback(async () => {
    try {
      const res = await fetch('/api/health');
      if (res.ok) setHealth(await res.json());
    } catch {
      // ignore
    }
  }, []);

  const fetchUpdateStatus = useCallback(async () => {
    try {
      const res = await fetch('/api/update/status');
      if (res.ok) setUpdateInfo(await res.json());
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    fetchUpdateStatus();
    const timer = window.setTimeout(fetchUpdateStatus, 4500);
    return () => window.clearTimeout(timer);
  }, [fetchUpdateStatus]);

  const scope = useCallback((qs: URLSearchParams) => {
    if (demoMode) qs.set('demo', 'true');
    if (projectFilter) qs.set('project', projectFilter);
    if (semanticOnly) qs.set('semantic_only', 'true');
    return qs;
  }, [demoMode, projectFilter, semanticOnly]);

  useEffect(() => {
    chainRequest.current++;
    setGraphLoaded(false);
    setSelectedNodeId(null);
    setDetail(null);
    setQueryResult(null);
  }, [scope, demoMode]);

  useEffect(() => {
    (window as unknown as { __linklinkAppReady?: boolean }).__linklinkAppReady = true;
    const onBackend = (ev: Event) => {
      const down = Boolean((ev as CustomEvent<{ down?: boolean }>).detail?.down);
      setBackendDown(down);
    };
    window.addEventListener('linklink-backend', onBackend);
    return () => window.removeEventListener('linklink-backend', onBackend);
  }, []);

  const fetchGraph = useCallback(async () => {
    const request = ++graphRequest.current;
    try {
      const qs = scope(new URLSearchParams());
      const res = await fetch(`/api/graph?${qs.toString()}`);
      if (res.ok) {
        const data: GraphData = await res.json();
        if (request === graphRequest.current) {
          setGraph(data);
          setGraphLoaded(true);
        }
      }
    } catch {
      // ignore
    }
  }, [scope]);

  useEffect(() => {
    fetchHealth();
    fetchGraph();
  }, [fetchHealth, fetchGraph]);

  // Live SSE updates from backend
  useEffect(() => {
    const es = new EventSource('/api/events');
    es.onmessage = (ev) => {
      try {
        const payload = JSON.parse(ev.data);
        if (
          payload.type === 'memory_updated' ||
          payload.type === 'vectors_updated' ||
          payload.type === 'session_updated' ||
          payload.type === 'settings_updated' ||
          payload.type === 'status_updated'
        ) {
          fetchHealth();
          if (!demoMode && ['memory_updated', 'vectors_updated'].includes(payload.type)) {
            setTopics(null);
            fetchGraph();
          }
        }
      } catch {
        // ignore
      }
    };
    return () => es.close();
  }, [demoMode, fetchGraph, fetchHealth]);

  useQueueSync(() => {
    fetchHealth();
    if (!demoMode) fetchGraph();
  });

  // Debounced natural-language query expansion
  useEffect(() => {
    const request = ++chainRequest.current;
    const trimmed = query.trim();
    if (!trimmed) {
      if (!selectedNodeId) {
        setQueryResult(null);
      }
      return;
    }
    const timer = window.setTimeout(async () => {
      const qs = scope(new URLSearchParams({ q: trimmed }));
      try {
        const res = await fetch(`/api/graph/query?${qs.toString()}`);
        if (res.ok) {
          const data: GraphQueryResult = await res.json();
          if (request === chainRequest.current) setQueryResult(data);
        }
      } catch {
        // ignore
      }
    }, 160);
    return () => window.clearTimeout(timer);
  }, [query, scope]);

  // Keyboard shortcut: Ctrl+K focuses search, Esc clears
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        searchInputRef.current?.focus();
      } else if (e.key === 'Escape') {
        if (importOpen) setImportOpen(false);
        else if (settingsOpen) setSettingsOpen(false);
        else if (controlsExpanded) setControlsExpanded(false);
        else if (selectedNodeId) {
          setSelectedNodeId(null);
          setDetail(null);
          if (!query.trim()) setQueryResult(null);
        } else if (query) {
          setQuery('');
          setQueryResult(null);
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [importOpen, settingsOpen, controlsExpanded, selectedNodeId, query]);

  useEffect(() => {
    if (!controlsExpanded) return;
    const onDown = (e: MouseEvent) => {
      if (controlsRef.current && !controlsRef.current.contains(e.target as Node)) {
        setControlsExpanded(false);
      }
    };
    window.addEventListener('mousedown', onDown);
    return () => window.removeEventListener('mousedown', onDown);
  }, [controlsExpanded]);

  // Select a node -> re-center chain on it & open floating detail card
  const handleSelectNode = useCallback(
    async (node: GraphNode | null) => {
      const request = ++chainRequest.current;
      if (!node) {
        setSelectedNodeId(null);
        setDetail(null);
        if (!query.trim()) {
          setQueryResult(null);
        }
        return;
      }
      setDetail(null);
      if(node.id.startsWith('ins_')){setDreamFocus(node.id);return}
      setSelectedNodeId(node.id);

      // Expand chain centered on clicked node
      const qs = scope(new URLSearchParams({ focus_id: node.id }));
      fetch(`/api/graph/query?${qs.toString()}`)
        .then((r) => (r.ok ? r.json() : null))
        .then((data) => {
          if (data && request === chainRequest.current) setQueryResult(data);
        })
        .catch(() => {});

      // Fetch full detail
      const dqs = demoMode ? '?demo=true' : '';
      fetch(`/api/memories/${encodeURIComponent(node.id)}${dqs}`)
        .then((r) => (r.ok ? r.json() : null))
        .then((data) => {
          if (data && request === chainRequest.current) setDetail(data);
        })
        .catch(() => {});
    },
    [demoMode, query, scope]
  );

  const selectedNode = useMemo(
    () => graph.nodes.find((n) => n.id === selectedNodeId) || null,
    [graph.nodes, selectedNodeId]
  );

  const connectedEdges = useMemo(() => {
    if (!selectedNodeId) return [];
    const nodeMap = new Map(graph.nodes.map((n) => [n.id, n]));
    const list: Array<{ edge: GraphEdge; neighbor: GraphNode }> = [];
    for (const e of graph.edges) {
      if (e.source === selectedNodeId) {
        const nb = nodeMap.get(e.target);
        if (nb) list.push({ edge: e, neighbor: nb });
      } else if (e.target === selectedNodeId) {
        const nb = nodeMap.get(e.source);
        if (nb) list.push({ edge: e, neighbor: nb });
      }
    }
    list.sort((a, b) => b.edge.weight - a.edge.weight);
    return list;
  }, [graph, selectedNodeId]);

  const matchedIds = useMemo(
    () => new Set(queryResult?.nodes.map((n) => n.id) || []),
    [queryResult]
  );

  const triggerCamera = (type: 'fit' | 'zoom_in' | 'zoom_out') => {
    setCameraAction((prev) => ({ type, seq: (prev?.seq ?? 0) + 1 }));
  };

  const embedding = !demoMode ? health?.embedding : undefined;
  const vectorMode = embedding && embedding.state !== 'disabled';
  const isEmptyReal = shouldShowEmptyImportPrompt(
    graphLoaded,
    graph.nodes.length,
    demoMode,
    semanticOnly || Boolean(projectFilter),
  );
  const { pref: themePref, mode: themeMode, palette, chainLayout } = useTheme();
  const themeTitle =
    themePref === 'light'
      ? '当前：浅色主题，点击切换为深色'
      : themePref === 'dark'
      ? '当前：深色主题，点击切换为跟随系统'
      : `当前：跟随系统（${themeMode === 'dark' ? '深色' : '浅色'}），点击切换为浅色`;

  return (
    <div className="relative h-screen w-screen overflow-hidden v3-ambient text-slate-800 select-none">
      {backendDown && (
        <div className="fixed inset-0 z-[80] flex items-center justify-center bg-black/25 p-6" role="alertdialog" aria-live="assertive">
          <div className="glass-panel max-w-md w-full rounded-3xl p-7 text-center">
            <div className="mx-auto mb-4 h-8 w-8 animate-spin rounded-full border-2 border-indigo-200 border-t-indigo-600" />
            <h1 className="mb-2 text-lg font-bold">正在重新连接本地服务…</h1>
            <p className="text-sm leading-relaxed opacity-80">本地服务暂时没有响应，正在自动重试。当前界面会保留，恢复后自动关闭此提示。</p>
          </div>
        </div>
      )}
      {/* Main Full-Bleed Canvas or List View */}
      {viewMode === 'graph' ? (
        <GraphCanvas
          graph={canvasGraph}
          queryResult={queryResult}
          selectedId={selectedNodeId}
          kindFilter={kindFilter}
          projectFilter={projectFilter}
          onSelectNode={handleSelectNode}
          cameraAction={cameraAction}
          chainLayout={chainLayout}
          paused={settingsOpen || importOpen || dreamFocus!==null}
        />
      ) : (
        <ListView
          nodes={graph.nodes}
          query={query}
          matchedIds={matchedIds}
          kindFilter={kindFilter}
          projectFilter={projectFilter}
          selectedId={selectedNodeId}
          onSelect={handleSelectNode}
        />
      )}

      {/* Floating Frosted-Glass Top Bar */}
      <header ref={headerRef} className="app-header fixed top-4 left-4 right-4 z-30 pointer-events-none" data-stacked={headerLayout.stacked}>
        {/* Center Floating Natural-Language Search Box */}
        <div className="app-search pointer-events-auto min-w-0" style={{ width: headerLayout.searchWidth }}>
          <div className="v3-search">
           <div className="v3-search-inner">
            <Search className="w-4 h-4 shrink-0" style={{ color: 'var(--v3-accent)' }} />
            <input
              ref={searchInputRef}
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="输入一句话找相关记忆，例如：构建卡住怎么解决…"
              className="w-full bg-transparent text-[13px] text-slate-800 placeholder:text-slate-400 focus:outline-none"
            />
            {queryResult && queryResult.nodes.length > 0 && (
              <span className="v3-count-chip shrink-0">
                连出 {queryResult.nodes.length} 条
              </span>
            )}
            {query && (
              <button
                onClick={() => {
                  setQuery('');
                  setSelectedNodeId(null);
                  setDetail(null);
                  setQueryResult(null);
                }}
                className="p-1 rounded-lg v3-btn cursor-pointer"
                aria-label="清空搜索"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            )}
            {!query && <span className="v3-kbd shrink-0">Ctrl K</span>}
           </div>
          </div>

          {/* Quick sample query chips in demo mode when search is empty */}
          {demoMode && !query && !selectedNodeId && viewMode === 'graph' && (
            <div className="mt-2 flex items-center justify-center gap-1.5 flex-wrap">
              {DEMO_SAMPLE_QUERIES.map((sq) => (
                <button
                  key={sq}
                  onClick={() => setQuery(sq)}
                  className="v3-sample px-2.5 py-1 rounded-full text-[11px] font-medium transition-colors cursor-pointer"
                >
                  试试：{sq}
                </button>
              ))}
            </div>
          )}
        </div>

        {/* Right Controls */}
        <div className="app-controls flex flex-col items-end gap-2">
        <div ref={toolbarRef} className="pointer-events-auto flex items-center gap-2">
        {updateInfo?.status === 'available' && updateInfo.latest_version && (
          <button
            onClick={() => openSettings('updates')}
            className="v3-update-chip px-2.5 py-1 rounded-full text-[11px] font-semibold inline-flex items-center gap-1 whitespace-nowrap transition-all cursor-pointer"
            title="点击查看更新日志并下载新版本"
          >
            <ArrowUpCircle className="w-3.5 h-3.5" />
            有新版本 v{updateInfo.latest_version}
          </button>
        )}
        {demoMode && (
          <span
            className="glass-pill px-2.5 py-1 rounded-full text-[11px] font-semibold text-amber-700 whitespace-nowrap"
            title="当前显示的是内置演示数据，不会混入真实数据库"
          >
            演示数据
          </span>
        )}
        <div className="v3-toolbar rounded-2xl p-1.5 flex items-center gap-1 shrink-0">
          <button
            onClick={() => setViewMode('graph')}
            className={`px-2.5 py-1.5 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer ${
              viewMode === 'graph'
                ? 'v3-btn-active'
                : 'v3-btn'
            }`}
          >
            <Network className="w-3.5 h-3.5" />
            图谱
          </button>
          <button
            onClick={() => setViewMode('list')}
            className={`px-2.5 py-1.5 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer ${
              viewMode === 'list'
                ? 'v3-btn-active'
                : 'v3-btn'
            }`}
          >
            <LayoutGrid className="w-3.5 h-3.5" />
            列表
          </button>

          <div className="w-px h-5 v3-divider mx-0.5" />

          <button
            onClick={() => setImportOpen(true)}
            className="px-2.5 py-1.5 rounded-xl text-xs font-medium v3-btn inline-flex items-center gap-1.5 transition-colors cursor-pointer"
          >
            <Database className="w-3.5 h-3.5 text-teal-600" />
            导入历史
          </button>

          <button
            onClick={() => toggleDemo(!demoMode)}
            className={`px-2.5 py-1.5 rounded-xl text-xs font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer ${
              demoMode
                ? 'bg-amber-50 text-amber-800 border border-amber-200'
                : 'v3-btn'
            }`}
            title="一键切换内置中文演示数据（不混入真实记忆）"
          >
            <Sparkles className="w-3.5 h-3.5 text-amber-500" />
            演示
          </button>

          {!demoMode && <button onClick={()=>setDreamFocus('')} title="记忆整理" aria-label="记忆整理" className="v3-btn rounded-xl p-1.5 cursor-pointer inline-flex items-center gap-1 text-xs">
            <Moon className="w-4 h-4"/><span className="hidden xl:inline">整理</span>
          </button>}
          <button
            onClick={() => openSettings('model')}
            aria-label="设置"
            className="relative p-1.5 rounded-xl v3-btn cursor-pointer"
            title="设置"
          >
            <Settings className="w-4 h-4" />
            {health && !health.llm.configured && (
              <span className="absolute top-1 right-1 w-2 h-2 rounded-full bg-amber-500 ring-2 ring-white" />
            )}
          </button>
        </div>
        </div>
        <div className="app-progress pointer-events-auto empty:hidden">
          {!settingsOpen && !importOpen && (
            <QueueProgressPill onClick={() => openSettings('import')} demoMode={demoMode} />
          )}
        </div>
        </div>
      </header>

      {/* Bottom-Left Floating Legend & Project Filters */}
      {!isEmptyReal && (
        <div className="v3-legend fixed bottom-4 left-4 z-20 flex flex-col gap-2 max-w-[calc(100vw-8rem)]">
          <div className="glass-pill rounded-2xl px-3 py-2 flex items-center gap-2 w-fit text-xs">
            <button type="button" aria-pressed={semanticOnly}
              className={`rounded-full px-2 py-1 cursor-pointer ${semanticOnly ? 'v3-chip-active' : 'v3-btn'}`}
              title="向量或本地中英技术概念匹配，最多三个互选近邻。推断不代表因果关系。"
              onClick={() => setSemanticOnly(v => !v)}>
              仅看语义关联
            </button>
            <span className="text-slate-500 tabular-nums">
              {graph.edges.filter(e => e.semantic).length} 条{vectorMode ? '语义' : '本地'}推断
              {vectorMode && (
                <span className="ml-2" title="独立环境变量配置。仅对活动记忆的标题和正文生成向量。">
                  · {{ ready: '向量就绪', degraded: '向量降级重试', indexing: '向量索引中', invalid: '向量配置无效', disabled: '已关闭' }[embedding.state]}
                  （{embedding.indexed}）
                  {embedding.queries && ' · 查询发送至模型'}
                  {embedding.relations && ' · 关系判定开启'}
                </span>
              )}
              {semanticOnly && !graph.edges.length && ' · 当前范围暂无匹配'}
            </span>
          </div>
          {/* Project filter pills */}
          {graph.projects.length > 0 && (
            <div className="glass-pill rounded-2xl px-2.5 py-1.5 flex items-center gap-1 flex-wrap">
              <button
                onClick={() => setProjectFilter(null)}
                className={`px-2.5 py-0.5 rounded-full text-xs font-medium tabular-nums transition-colors cursor-pointer ${
                  projectFilter === null
                    ? 'v3-chip-active'
                    : 'v3-btn'
                }`}
              >
                全部项目{!projectFilter && ` (${graph.nodes.length})`}
              </button>
              {graph.projects.map((p) => (
                <button
                  key={p}
                  onClick={() => setProjectFilter(projectFilter === p ? null : p)}
                  className={`px-2.5 py-0.5 rounded-full text-xs font-medium tabular-nums transition-colors cursor-pointer ${
                    projectFilter === p
                      ? 'v3-grad-active'
                      : 'v3-btn'
                  }`}
                >
                  {p}
                </button>
              ))}
            </div>
          )}

          {/* Memory type legend */}
          <div className="glass-pill rounded-2xl px-3 py-1.5 flex items-center gap-2.5 flex-wrap w-fit">
            {(Object.keys(KIND_META) as MemoryKind[]).map((k) => {
              const m = KIND_META[k];
              const active = kindFilter === k;
              return (
                <button
                  key={k}
                  onClick={() => setKindFilter(active ? null : k)}
                  className={`inline-flex items-center gap-1.5 text-xs font-medium px-2 py-0.5 rounded-full transition-all cursor-pointer ${
                    active
                      ? 'v3-chip-active'
                      : kindFilter
                      ? 'opacity-45 hover:opacity-80 v3-muted'
                      : 'v3-btn'
                  }`}
                >
                  <KindGlyph kind={k} mode={themeMode} palette={palette} />
                  {m.label}
                </button>
              );
            })}
          </div>
        </div>
      )}

      {/* Bottom-Right Zoom, Theme & Layout Controls */}
      {!isEmptyReal && (
        <div
          ref={controlsRef}
          className={`fixed bottom-4 z-20 flex flex-col items-end gap-2 transition-[right] duration-200 ${
            selectedNode ? 'right-[418px]' : 'right-4'
          }`}
        >
          {controlsExpanded && (
            <div
              className="v3-view-options glass-panel rounded-2xl p-3 w-64 space-y-3 animate-modal-in"
              role="region"
              aria-label="视图与外观快捷选项"
            >
              <div>
                <div className="text-xs font-semibold v3-muted mb-1.5 px-0.5">显示模式</div>
                <div className="grid grid-cols-3 gap-1 p-0.5 rounded-xl bg-slate-100 border border-slate-200/70">
                  {(
                    [
                      { id: 'light' as ThemePref, label: '浅色', icon: Sun },
                      { id: 'dark' as ThemePref, label: '深色', icon: Moon },
                      { id: 'system' as ThemePref, label: '系统', icon: Monitor },
                    ]
                  ).map(({ id, label, icon: Icon }) => {
                    const active = themePref === id;
                    return (
                      <button
                        key={id}
                        type="button"
                        onClick={() => setThemePref(id)}
                        aria-pressed={active}
                        className={`px-2 py-1.5 rounded-lg text-xs font-medium inline-flex items-center justify-center gap-1 transition-colors cursor-pointer ${
                          active ? 'v3-btn-active' : 'v3-btn'
                        }`}
                      >
                        <Icon className="w-3.5 h-3.5" aria-hidden="true" />
                        {label}
                      </button>
                    );
                  })}
                </div>
              </div>

              {viewMode === 'graph' && (
                <div>
                  <div className="text-xs font-semibold v3-muted mb-1.5 px-0.5">查询链连线方向</div>
                  <div className="grid grid-cols-2 gap-1 p-0.5 rounded-xl bg-slate-100 border border-slate-200/70">
                    {(
                      [
                        { id: 'radial' as ChainLayoutMode, label: '上下左右连接', icon: GitFork },
                        { id: 'horizontal' as ChainLayoutMode, label: '向右连接', icon: ArrowRight },
                      ]
                    ).map(({ id, label, icon: Icon }) => {
                      const active = chainLayout === id;
                      return (
                        <button
                          key={id}
                          type="button"
                          onClick={() => setChainLayout(id)}
                          aria-pressed={active}
                          className={`px-2 py-1.5 rounded-lg text-xs font-medium inline-flex items-center justify-center gap-1 transition-colors cursor-pointer ${
                            active ? 'v3-btn-active' : 'v3-btn'
                          }`}
                        >
                          <Icon className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                          <span>{label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>
          )}

          <div className="glass-pill rounded-2xl p-1 flex items-center gap-0.5">
            {viewMode === 'graph' && (
              <>
                <button
                  type="button"
                  onClick={() => triggerCamera('zoom_in')}
                  className="p-2 rounded-xl v3-btn cursor-pointer"
                  title="放大"
                  aria-label="放大"
                >
                  <ZoomIn className="w-4 h-4" aria-hidden="true" />
                </button>
                <button
                  type="button"
                  onClick={() => triggerCamera('zoom_out')}
                  className="p-2 rounded-xl v3-btn cursor-pointer"
                  title="缩小"
                  aria-label="缩小"
                >
                  <ZoomOut className="w-4 h-4" aria-hidden="true" />
                </button>
                <button
                  type="button"
                  onClick={() => triggerCamera('fit')}
                  className="p-2 rounded-xl v3-btn cursor-pointer"
                  title="重置视图"
                  aria-label="重置视图"
                >
                  <LocateFixed className="w-4 h-4" aria-hidden="true" />
                </button>
                <div className="w-px h-4 v3-divider mx-0.5" />
              </>
            )}
            <button
              type="button"
              onClick={cycleThemePref}
              className="p-2 rounded-xl v3-btn cursor-pointer"
              title={themeTitle}
              aria-label={themeTitle}
            >
              {themePref === 'system' ? (
                <Monitor className="w-4 h-4" aria-hidden="true" />
              ) : themeMode === 'dark' ? (
                <Sun className="w-4 h-4" aria-hidden="true" />
              ) : (
                <Moon className="w-4 h-4" aria-hidden="true" />
              )}
            </button>
            <button
              type="button"
              onClick={() => setControlsExpanded((v) => !v)}
              className={`p-2 rounded-xl cursor-pointer transition-colors ${
                controlsExpanded ? 'v3-btn-active' : 'v3-btn'
              }`}
              title={controlsExpanded ? '收起视图选项' : '展开明暗与连线方向选项'}
              aria-label={controlsExpanded ? '收起视图选项' : '展开明暗与连线方向选项'}
              aria-expanded={controlsExpanded}
            >
              {controlsExpanded ? (
                <ChevronDown className="w-4 h-4" aria-hidden="true" />
              ) : (
                <ChevronUp className="w-4 h-4" aria-hidden="true" />
              )}
            </button>
          </div>
        </div>
      )}

      {/* Empty State Onboarding Card */}
      {isEmptyReal && (
        <div className="fixed inset-0 z-20 pointer-events-none flex items-center justify-center p-6">
          <div className="pointer-events-auto max-w-md w-full glass-panel rounded-3xl p-7 text-center animate-modal-in">
            <div className="w-14 h-14 rounded-2xl bg-gradient-to-br from-indigo-500 to-teal-500 text-white flex items-center justify-center mx-auto mb-4 shadow-md">
              <Sparkles className="w-7 h-7" />
            </div>
            <h1 className="text-lg font-bold text-slate-900 mb-2">
              欢迎使用连连看 · linklink
            </h1>
            <p className="text-sm text-slate-500 leading-relaxed mb-6">
              你的本地记忆库目前还是空的。你可以导入本机 OpenCode / Grok Build / Codex 的历史会话，或先开启内置演示数据体验关系图谱的连线高亮效果。
            </p>
            <div className="flex flex-col sm:flex-row items-center justify-center gap-2.5">
              <button
                onClick={() => toggleDemo(true)}
                className="w-full sm:w-auto px-5 py-2.5 rounded-xl text-xs font-semibold bg-indigo-600 text-white hover:bg-indigo-700 shadow-xs inline-flex items-center justify-center gap-1.5 cursor-pointer"
              >
                <Sparkles className="w-4 h-4" />
                开启演示数据体验图谱
              </button>
              <button
                onClick={() => setImportOpen(true)}
                className="w-full sm:w-auto px-5 py-2.5 rounded-xl text-xs font-semibold bg-white text-slate-700 border border-slate-200 hover:border-indigo-300 inline-flex items-center justify-center gap-1.5 cursor-pointer"
              >
                <Database className="w-4 h-4 text-teal-600" />
                导入历史会话
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Floating Translucent Detail Card */}
      {selectedNode && (
        <DetailCard
          node={selectedNode}
          detail={detail}
          connectedEdges={connectedEdges}
          onClose={() => handleSelectNode(null)}
          onJumpToNode={(id) => {
            const target = graph.nodes.find((n) => n.id === id);
            if (target) handleSelectNode(target);
          }}
        />
      )}

      {/* History Import Modal */}
      <ImportModal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        onImportDone={() => {
          fetchHealth();
          if (!demoMode) fetchGraph();
        }}
      />

      {dreamFocus!==null&&!demoMode&&<Dreaming focus={dreamFocus} close={()=>setDreamFocus(null)}
        show={!!topics} onGraph={(show,items)=>{setTopics(show?items:null);setSemanticOnly(false);setViewMode('graph');setQuery('');setQueryResult(null)}}
        onSource={id=>{
          const node=graph.nodes.find(n=>n.id===id);
          if(node){setDreamFocus(null);handleSelectNode(node)}
          else {setSemanticOnly(false);setProjectFilter(null)}
        }} />}
      {/* Settings Modal */}
      <SettingsModal
        open={settingsOpen}
        initialSection={settingsSection}
        onImportDone={() => {
          fetchHealth();
          if (!demoMode) fetchGraph();
        }}
        demoMode={demoMode}
        health={health}
        onToggleDemo={toggleDemo}
        onClose={() => setSettingsOpen(false)}
        onSaved={fetchHealth}
        onUpdateChanged={(u) => setUpdateInfo(u)}
      />
    </div>
  );
}

function KindGlyph({ kind, mode, palette }: { kind: MemoryKind; mode: 'light' | 'dark'; palette: PaletteId }) {
  const g = getCanvasTheme(mode, palette).kinds[kind];
  const id = `lg-${palette}-${kind}-${mode}`;
  const stroke = `url(#${id})`;
  const sw = 2.2;
  let shape: React.ReactNode;
  if (kind === 'pitfall') {
    shape = <path d="M7 1.8 L12.4 11.6 L1.6 11.6 Z" strokeLinejoin="round" />;
  } else if (kind === 'convention') {
    shape = <path d="M7 1.2 L12.2 4.1 L12.2 9.9 L7 12.8 L1.8 9.9 L1.8 4.1 Z" strokeLinejoin="round" />;
  } else if (kind === 'preference') {
    shape = <path d="M7 12.2 C2.2 8.8 1.2 6.2 2.4 4.2 C3.5 2.4 6 2.6 7 4.4 C8 2.6 10.5 2.4 11.6 4.2 C12.8 6.2 11.8 8.8 7 12.2 Z" strokeLinejoin="round" />;
  } else if (kind === 'todo') {
    shape = <rect x="1.8" y="1.8" width="10.4" height="10.4" rx="3" />;
  } else {
    shape = <circle cx="7" cy="7" r="5.3" />;
  }
  return (
    <svg width="14" height="14" viewBox="0 0 14 14" className="shrink-0" aria-hidden="true">
      <defs>
        <linearGradient id={id} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor={g.a} />
          <stop offset="1" stopColor={g.b} />
        </linearGradient>
      </defs>
      <g fill="none" stroke={stroke} strokeWidth={sw}>
        {shape}
      </g>
    </svg>
  );
}
