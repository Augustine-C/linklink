import React, { useEffect, useRef, useState } from 'react';
import {
  CheckCircle2,
  Database,
  FileJson,
  FolderOpen,
  FolderSearch,
  Loader2,
  RefreshCw,
  ShieldCheck,
  X,
  XCircle,
} from 'lucide-react';
import { ImportRunState, ScanResult } from '../types';
import { QueueProgressCard, refreshQueueProgress, useQueueProgress } from './QueueProgress';

interface ImportModalProps {
  open: boolean;
  onClose: () => void;
  onImportDone: () => void;
  embedded?: boolean;
}

export const ImportModal: React.FC<ImportModalProps> = ({ open, onClose, onImportDone, embedded = false }) => {
  const [tab, setTab] = useState<'local' | 'json'>('local');
  const [sinceDays, setSinceDays] = useState<number>(30);
  const [scanning, setScanning] = useState(false);
  const [scan, setScan] = useState<ScanResult | null>(null);
  const [selected, setSelected] = useState<Record<string, boolean>>({
    opencode: true,
    grok_build: true,
    codex: false,
  });
  const [jsonText, setJsonText] = useState('');
  const [runState, setRunState] = useState<ImportRunState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [customPaths, setCustomPaths] = useState<Record<string, string>>(() => {
    try {
      return JSON.parse(localStorage.getItem('linklink.importPaths') || '{}');
    } catch {
      return {};
    }
  });
  const [pathEditor, setPathEditor] = useState<string | null>(null);
  const [pathDraft, setPathDraft] = useState('');
  const [picking, setPicking] = useState<string | null>(null);
  const extraction = useQueueProgress();
  const extractionRef = useRef<HTMLDivElement | null>(null);
  const [scrollToExtraction, setScrollToExtraction] = useState(0);

  useEffect(() => {
    if (!open || scrollToExtraction === 0) return;
    const timer = window.setTimeout(() => {
      extractionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
    }, 100);
    return () => window.clearTimeout(timer);
  }, [open, scrollToExtraction]);

  const runScan = async (days: number, pathsOverride?: Record<string, string>) => {
    setScanning(true);
    setError(null);
    const paths = pathsOverride ?? customPaths;
    try {
      const params = new URLSearchParams();
      if (days > 0) params.set('since_days', String(days));
      if (paths.opencode?.trim()) params.set('opencode_db_path', paths.opencode.trim());
      if (paths.codex?.trim()) params.set('codex_home', paths.codex.trim());
      if (paths.grok_build?.trim()) params.set('grok_home', paths.grok_build.trim());
      const qs = params.toString() ? '?' + params.toString() : '';
      const res = await fetch('/api/import/scan' + qs);
      if (!res.ok) throw new Error('扫描失败');
      const data: ScanResult = await res.json();
      setScan(data);
    } catch (e: unknown) {
      setError(e instanceof Error ? e.message : '扫描失败');
    } finally {
      setScanning(false);
    }
  };

  const savePaths = (next: Record<string, string>) => {
    setCustomPaths(next);
    try {
      localStorage.setItem('linklink.importPaths', JSON.stringify(next));
    } catch {
      // ignore storage failures
    }
  };

  const applyPath = (source: string, value: string) => {
    const next = { ...customPaths, [source]: value.trim() };
    if (!value.trim()) delete next[source];
    savePaths(next);
    setPathEditor(null);
    runScan(sinceDays, next);
  };

  const pickFolder = async (source: string) => {
    setPicking(source);
    try {
      const res = await fetch('/api/import/pick-path', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ source }),
      });
      const data = await res.json();
      if (data.supported === false) {
        setPathEditor(source);
        setPathDraft(customPaths[source] || '');
        return;
      }
      if (data.path) applyPath(source, String(data.path));
    } catch {
      setPathEditor(source);
      setPathDraft(customPaths[source] || '');
    } finally {
      setPicking(null);
    }
  };

  useEffect(() => {
    if (!open) return;
    runScan(sinceDays);
    fetch('/api/import/status')
      .then((r) => r.json())
      .then((s: ImportRunState) => {
        if (s.status !== 'idle') setRunState(s);
      })
      .catch(() => {});
  }, [open, sinceDays]);

  // Poll status while running
  useEffect(() => {
    if (!open || runState?.status !== 'running') return;
    const timer = window.setInterval(async () => {
      try {
        const res = await fetch('/api/import/status');
        const st: ImportRunState = await res.json();
        setRunState(st);
        if (st.status !== 'running') {
          onImportDone();
          runScan(sinceDays);
        }
      } catch {
        // ignore transient poll error
      }
    }, 650);
    return () => window.clearInterval(timer);
  }, [open, runState?.status, sinceDays, onImportDone]);

  if (!open) return null;

  const isRunning = runState?.status === 'running';

  const handleStart = async () => {
    setError(null);
    const body =
      tab === 'json'
        ? { sources: [], generic_json: jsonText }
        : {
            sources: Object.entries(selected)
              .filter(([, v]) => v)
              .map(([k]) => k),
            since_days: sinceDays > 0 ? sinceDays : null,
            opencode_db_path: customPaths.opencode?.trim() || null,
            codex_home: customPaths.codex?.trim() || null,
            grok_home: customPaths.grok_build?.trim() || null,
          };

    try {
      const res = await fetch('/api/import/start', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });
      if (!res.ok) {
        const msg = await res.text();
        throw new Error(msg || '启动导入失败');
      }
      const stRes = await fetch('/api/import/status');
      setRunState(await stRes.json());
      void refreshQueueProgress();
      setScrollToExtraction((n) => n + 1);
    } catch (e: unknown) {
      setError(e instanceof Error ? e.message : '启动导入失败');
    }
  };

  const handleCancel = async () => {
    await fetch('/api/import/cancel', { method: 'POST' });
  };

  const handleFileUpload = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => setJsonText(String(reader.result || ''));
    reader.readAsText(file);
  };

  const selectedNewCount =
    scan?.sources
      .filter((s) => selected[s.source])
      .reduce((acc, s) => acc + s.new_count, 0) ?? 0;

  return (
    <div className={embedded ? "settings-import" : "fixed inset-0 z-50 bg-slate-900/20 backdrop-blur-xs flex items-center justify-center p-4"}>
      <div className={embedded ? "settings-import-inner" : "w-full max-w-2xl glass-panel rounded-2xl overflow-hidden animate-modal-in"}>
        {!embedded && (
        <div className="px-6 py-4 border-b border-slate-200/80 flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <div className="w-8 h-8 rounded-xl bg-indigo-50 border border-indigo-100 flex items-center justify-center text-indigo-600">
              <Database className="w-4 h-4" />
            </div>
            <div>
              <h2 className="text-[15px] font-semibold text-slate-900">导入历史会话</h2>
              <p className="text-xs text-slate-500">
                严格只读扫描本机数据，自动去重与脱敏，并在后台限速整理为长期记忆
              </p>
            </div>
          </div>
          <button
            onClick={onClose}
            className="p-1.5 rounded-xl text-slate-400 hover:text-slate-700 hover:bg-slate-100 cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        )}

        {/* Tabs */}
        <div className="px-6 pt-3 flex items-center justify-between border-b border-slate-200/60 bg-slate-50/40">
          <div className="flex gap-1">
            <button
              onClick={() => setTab('local')}
              className={`px-3.5 py-2 text-xs font-semibold rounded-t-xl border-b-2 transition-colors cursor-pointer ${
                tab === 'local'
                  ? 'border-indigo-600 text-indigo-700 bg-white/80'
                  : 'border-transparent text-slate-500 hover:text-slate-700'
              }`}
            >
              <FolderSearch className="w-3.5 h-3.5 inline mr-1.5" />
              自动扫描本机工具
            </button>
            <button
              onClick={() => setTab('json')}
              className={`px-3.5 py-2 text-xs font-semibold rounded-t-xl border-b-2 transition-colors cursor-pointer ${
                tab === 'json'
                  ? 'border-indigo-600 text-indigo-700 bg-white/80'
                  : 'border-transparent text-slate-500 hover:text-slate-700'
              }`}
            >
              <FileJson className="w-3.5 h-3.5 inline mr-1.5" />
              通用 JSON 导入
            </button>
          </div>
          <span className="inline-flex items-center gap-1 text-[11px] text-teal-700 bg-teal-50 border border-teal-100 px-2 py-0.5 rounded-full mb-1.5">
            <ShieldCheck className="w-3 h-3" />
            只读安全访问
          </span>
        </div>

        {/* Body */}
        <div className={embedded ? "settings-import-body space-y-4" : "p-6 space-y-4 max-h-[65vh] overflow-y-auto"}>
          {tab === 'local' ? (
            <>
              {/* Time range & Rescan */}
              <div className="flex items-center justify-between gap-3 flex-wrap">
                <div className="flex items-center gap-1.5">
                  <span className="text-xs text-slate-500 mr-1">时间范围：</span>
                  {[
                    { label: '最近 7 天', days: 7 },
                    { label: '最近 30 天', days: 30 },
                    { label: '最近 90 天', days: 90 },
                    { label: '全部历史', days: 0 },
                  ].map((opt) => (
                    <button
                      key={opt.days}
                      onClick={() => setSinceDays(opt.days)}
                      className={`px-2.5 py-1 rounded-lg text-xs font-medium border transition-colors cursor-pointer ${
                        sinceDays === opt.days
                          ? 'bg-indigo-600 text-white border-indigo-600'
                          : 'bg-white text-slate-600 border-slate-200 hover:border-indigo-300'
                      }`}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
                <button
                  onClick={() => runScan(sinceDays)}
                  disabled={scanning}
                  className="inline-flex items-center gap-1.5 px-3 py-1 rounded-lg text-xs font-medium text-slate-600 bg-white border border-slate-200 hover:border-slate-300 cursor-pointer"
                >
                  <RefreshCw className={`w-3.5 h-3.5 ${scanning ? 'animate-spin' : ''}`} />
                  重新扫描
                </button>
              </div>

              {/* Discovered Sources */}
              <div className="space-y-2.5">
                {scanning && !scan ? (
                  <div className="py-10 text-center text-sm text-slate-500">
                    <Loader2 className="w-5 h-5 animate-spin mx-auto mb-2 text-indigo-500" />
                    正在扫描本机历史会话…
                  </div>
                ) : (
                  scan?.sources.map((src) => (
                    <div
                      key={src.source}
                      className={`block p-4 rounded-xl border transition-all cursor-pointer ${
                        selected[src.source]
                          ? 'bg-indigo-50/40 border-indigo-200'
                          : 'bg-white border-slate-200 hover:border-slate-300'
                      }`}
                    >
                      <div className="flex items-start justify-between gap-3">
                        <div className="flex items-start gap-3">
                          <input
                            type="checkbox"
                            checked={Boolean(selected[src.source])}
                            onChange={(e) =>
                              setSelected((prev) => ({
                                ...prev,
                                [src.source]: e.target.checked,
                              }))
                            }
                            className="mt-1 rounded border-slate-300 text-indigo-600 focus:ring-indigo-500"
                          />
                          <div>
                            <div className="flex items-center gap-2">
                              <span className="text-sm font-semibold text-slate-900">
                                {src.display_name}
                              </span>
                              <span
                                className={`text-[11px] px-2 py-0.5 rounded-full font-medium ${
                                  src.available
                                    ? 'bg-emerald-50 text-emerald-700 border border-emerald-200'
                                    : 'bg-slate-100 text-slate-500'
                                }`}
                              >
                                {src.available ? '已检测到' : '未检测到'}
                              </span>
                            </div>
                            {src.detected_path && (
                              <div className="text-[11px] text-slate-400 font-mono mt-0.5 break-all">
                                {src.detected_path}
                              </div>
                            )}
                            {src.note && (
                              <div className="text-xs text-slate-500 mt-1 break-all leading-relaxed">{src.note}</div>
                            )}
                            <div className="mt-2 flex items-center gap-2 flex-wrap">
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.preventDefault();
                                  e.stopPropagation();
                                  pickFolder(src.source);
                                }}
                                disabled={picking === src.source || scanning}
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-lg text-[11px] font-medium text-indigo-700 bg-white border border-indigo-200 hover:border-indigo-400 hover:bg-indigo-50 transition-colors cursor-pointer disabled:opacity-50"
                              >
                                {picking === src.source ? (
                                  <Loader2 className="w-3 h-3 animate-spin" />
                                ) : (
                                  <FolderOpen className="w-3 h-3" />
                                )}
                                选择目录…
                              </button>
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.preventDefault();
                                  e.stopPropagation();
                                  setPathEditor(pathEditor === src.source ? null : src.source);
                                  setPathDraft(customPaths[src.source] || '');
                                }}
                                className="px-2 py-0.5 rounded-lg text-[11px] font-medium text-slate-600 bg-white border border-slate-200 hover:border-slate-300 transition-colors cursor-pointer"
                              >
                                输入路径
                              </button>
                              {customPaths[src.source] && (
                                <button
                                  type="button"
                                  onClick={(e) => {
                                    e.preventDefault();
                                    e.stopPropagation();
                                    applyPath(src.source, '');
                                  }}
                                  className="px-2 py-0.5 rounded-lg text-[11px] text-slate-500 hover:text-rose-600 transition-colors cursor-pointer"
                                >
                                  恢复自动检测
                                </button>
                              )}
                            </div>
                            {customPaths[src.source] && pathEditor !== src.source && (
                              <div className="mt-1 text-[11px] text-indigo-600 font-mono break-all">
                                手动指定：{customPaths[src.source]}
                              </div>
                            )}
                            {pathEditor === src.source && (
                              <div
                                className="mt-2 flex items-center gap-1.5"
                                onClick={(e) => {
                                  e.preventDefault();
                                  e.stopPropagation();
                                }}
                              >
                                <input
                                  data-import-path-input
                                  aria-label="自定义导入路径"
                                  ref={(el) => {
                                    if (!el) return;
                                    const cancel = () => setPathEditor(null);
                                    el.addEventListener('linklink-cancel-path', cancel);
                                    return () => el.removeEventListener('linklink-cancel-path', cancel);
                                  }}
                                  value={pathDraft}
                                  onChange={(e) => setPathDraft(e.target.value)}
                                  onKeyDown={(e) => {
                                    if (e.key === 'Enter') applyPath(src.source, pathDraft);
                                    if (e.key === 'Escape') setPathEditor(null);
                                  }}
                                  placeholder={
                                    src.source === 'codex'
                                      ? '例如 ~/.codex 或其中的 sessions、archived_sessions 目录'
                                      : src.source === 'grok_build'
                                      ? '例如 C:\\Users\\用户名\\.grok 或其中的 sessions 目录'
                                      : '例如 C:\\Users\\用户名\\.local\\share\\opencode 或 opencode.db'
                                  }
                                  className="flex-1 min-w-0 rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-[11px] font-mono text-slate-800 focus:outline-none focus:border-indigo-400 focus:ring-2 focus:ring-indigo-100"
                                  autoFocus
                                />
                                <button
                                  type="button"
                                  onClick={() => applyPath(src.source, pathDraft)}
                                  className="px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-indigo-600 text-white hover:bg-indigo-700 cursor-pointer"
                                >
                                  使用此路径
                                </button>
                              </div>
                            )}
                          </div>
                        </div>
                        <div className="text-right shrink-0">
                          <div className="text-sm font-semibold text-slate-900">
                            {src.new_count} 条待导入
                          </div>
                          <div className="text-[11px] text-slate-400">
                            共 {src.total_found} 条 · 已导入 {src.already_imported_count}
                          </div>
                        </div>
                      </div>
                    </div>
                  ))
                )}
              </div>
            </>
          ) : (
            <div className="space-y-3">
              <div className="flex items-center justify-between">
                <p className="text-xs text-slate-600">
                  支持标准会话数组或 <code className="px-1 py-0.5 rounded bg-slate-100">{'{"sessions":[...]}'}</code> 格式（Codex 或其他工具导出均可转换后导入）。
                </p>
                <label className="px-3 py-1.5 rounded-lg text-xs font-medium bg-white border border-slate-200 hover:border-indigo-300 text-slate-700 cursor-pointer shrink-0">
                  选择 JSON 文件
                  <input
                    type="file"
                    accept=".json,application/json"
                    onChange={handleFileUpload}
                    className="hidden"
                  />
                </label>
              </div>
              <textarea
                value={jsonText}
                onChange={(e) => setJsonText(e.target.value)}
                rows={8}
                placeholder={JSON.stringify({ sessions: [{ id: "ext_1", source: "codex", project: "my-app", title: "性能优化记录", messages: [{ role: "user", content: "..." }, { role: "assistant", content: "..." }] }] }, null, 2)}
                className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-xs font-mono text-slate-800 focus:outline-none focus:border-indigo-400 focus:ring-2 focus:ring-indigo-100"
              />
            </div>
          )}

          {/* Live Progress Card */}
          {runState && runState.status !== 'idle' && (
            <div className="p-4 rounded-xl bg-slate-50 border border-slate-200/80 space-y-2">
              <div className="flex items-center justify-between text-xs">
                <span className="font-semibold text-slate-800 flex items-center gap-1.5">
                  {runState.status === 'running' && (
                    <Loader2 className="w-3.5 h-3.5 animate-spin text-indigo-600" />
                  )}
                  {runState.status === 'completed' && (
                    <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600" />
                  )}
                  {(runState.status === 'cancelled' || runState.status === 'failed') && (
                    <XCircle className="w-3.5 h-3.5 text-rose-500" />
                  )}
                  {runState.status === 'running'
                    ? `正在导入：${runState.current_title || '准备中…'}`
                    : runState.status === 'completed'
                    ? '导入完成（后台将按限速队列自动整理为长期记忆）'
                    : runState.status === 'cancelled'
                    ? '已取消导入（已完成部分已保留，可随时续传）'
                    : '导入遇到错误'}
                </span>
                <span className="text-slate-500 font-mono">
                  {runState.processed} / {runState.total}
                </span>
              </div>
              <div className="h-2 rounded-full bg-slate-200 overflow-hidden">
                <div
                  className="h-full bg-indigo-600 transition-all duration-300"
                  style={{
                    width: `${
                      runState.total > 0
                        ? Math.round((runState.processed / runState.total) * 100)
                        : 0
                    }%`,
                  }}
                />
              </div>
              <div className="flex items-center gap-4 text-[11px] text-slate-500">
                <span>新增导入：{runState.imported}</span>
                <span>跳过重复：{runState.skipped}</span>
                <span>失败：{runState.failed}</span>
              </div>
            </div>
          )}

          {!embedded && ((runState && runState.status !== 'idle') || (extraction?.remaining ?? 0) > 0) && (
            <div ref={extractionRef}>
              <QueueProgressCard />
              <p className="mt-2 px-1 text-[11px] text-slate-500">
                关闭此窗口后，记忆整理仍会在后台继续。
              </p>
            </div>
          )}

          {error && (
            <div className="p-3 rounded-xl bg-rose-50 border border-rose-200 text-xs text-rose-700">
              {error}
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="px-6 py-3.5 border-t border-slate-200/80 bg-slate-50/70 flex items-center justify-between">
          <div className="text-xs text-slate-500">
            {tab === 'local'
              ? `预计本次将导入 ${selectedNewCount} 条新会话`
              : '重复导入会自动按来源与会话 ID 去重'}
          </div>
          <div className="flex items-center gap-2">
            {isRunning ? (
              <button
                onClick={handleCancel}
                className="px-4 py-2 rounded-xl text-xs font-semibold bg-rose-50 text-rose-700 border border-rose-200 hover:bg-rose-100 cursor-pointer"
              >
                取消导入
              </button>
            ) : (
              <>
                {!embedded && (
                <button
                  onClick={onClose}
                  className="px-4 py-2 rounded-xl text-xs font-medium text-slate-600 hover:bg-slate-200/60 cursor-pointer"
                >
                  关闭
                </button>
                )}
                <button
                  onClick={handleStart}
                  disabled={tab === 'json' ? !jsonText.trim() : selectedNewCount === 0}
                  className="px-4 py-2 rounded-xl text-xs font-semibold bg-indigo-600 text-white hover:bg-indigo-700 disabled:opacity-45 disabled:cursor-not-allowed shadow-xs cursor-pointer"
                >
                  开始导入
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
