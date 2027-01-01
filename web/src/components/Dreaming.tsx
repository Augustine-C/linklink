import React, { useCallback, useEffect, useState, useRef } from 'react';
import { Moon, Play, Pause, RotateCcw, X, SlidersHorizontal, Network, BookOpen } from 'lucide-react';
import { GraphData, GraphNode } from '../types';
import './dreaming.css';

type Settings = {
  enabled: boolean;
  light: number;
  rem: number;
  deep: number;
  budget: number;
  ac_only: boolean;
  memories: boolean;
  projects: string[];
  provider: string;
};
type Turn = {
  id: string;
  session: string;
  project: string;
  preview: string;
  quality: string;
  revision: string;
  reason: string;
  method: string;
};
type Proposal = {
  id: string;
  project: string;
  title: string;
  reason: string;
  status: string;
  text: string;
  peer?: string;
  target: string;
  related?: string;
};
export type Insight = {
  id: string;
  title: string;
  summary: string;
  category: string;
  generated_at: number;
  project: string;
  model: string;
  evidence: { memory_id: string; session_id: string; quote: string; kind: GraphNode['kind'] }[];
};
type Report = {
  at: number;
  project: string;
  added: number;
  decisions: string[];
  issues: string[];
  resolved?: string[];
  pending: number;
  topics: string[];
};
type Data = {
  settings: Settings;
  configured: boolean;
  model: string;
  endpoint: string;
  status: string;
  pending: number;
  processed: number;
  next_retry: number | null;
  progress: { paused: boolean; idle: number; calls: number; done: number; failed: number };
  insights: Insight[];
  proposals: Proposal[];
  turns: Turn[];
  reports: Report[];
};
const tabs = ['主题知识', '临时对话', '清理建议', '历史报告', '整理设置'];
const categories: Record<string, string> = {
  knowledge: '项目知识',
  solution: '解决方案',
  decision: '决策演进',
  preference: '使用习惯',
};
export function withInsights(base: GraphData, insights: Insight[]): GraphData {
  const ids = new Set(base.nodes.map((n) => n.id));
  const nodes = [...base.nodes],
    edges = [...base.edges];
  for (const i of insights) {
    if (!i.evidence.every((e) => ids.has(e.memory_id))) continue;
    nodes.push({
      id: i.id,
      title: '✦ 归纳 · ' + i.title,
      kind: i.evidence[0].kind,
      content: i.summary,
      project: i.project,
      tags: [],
      status: 'active',
      created_at: i.generated_at,
      updated_at: i.generated_at,
      degree: i.evidence.length,
    });
    i.evidence.forEach((e) =>
      edges.push({
        id: i.id + ':' + e.memory_id,
        source: i.id,
        target: e.memory_id,
        kind: 'evidence',
        weight: 0.82,
        label: '归纳来源',
      }),
    );
  }
  return { ...base, nodes, edges };
}
export function Dreaming({
  close,
  focus,
  show,
  onGraph,
  onSource,
}: {
  close: () => void;
  focus: string;
  show: boolean;
  onGraph: (show: boolean, items: Insight[]) => void;
  onSource: (id: string) => void;
}) {
  const [data, setData] = useState<Data>();
  const [tab, setTab] = useState(0);
  const [q, setQ] = useState('');
  const [projects, setProjects] = useState<string[]>([]);
  const [draft, setDraft] = useState<Settings>();
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState('');
  const dialog = useRef<HTMLDialogElement>(null);
  const seq = useRef(0);
  const refresh = useCallback(async () => {
    const request = ++seq.current;
    try {
      const r = await fetch('/api/dreaming');
      if (!r.ok) throw Error();
      const d: Data = await r.json();
      if (request === seq.current) setData(d);
    } catch {
      setError('无法获取整理状态，请检查本地服务。');
    }
  }, []);
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    refresh();
    const timer = window.setInterval(refresh, 5000);
    fetch('/api/projects')
      .then((r) => r.json())
      .then((v) => setProjects(v.projects || []))
      .catch(() => setError('无法读取项目'));
    return () => {
      clearInterval(timer);
      el.close();
    };
  }, [refresh]);
  const send = async (action: string, args: object = {}) => {
    setBusy(true);
    setError('');
    setMessage('');
    try {
      const res = await fetch('/api/dreaming', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ action, ...args }),
      });
      if (!res.ok) {
        setError(await res.text());
        return;
      }
      await refresh();
      if (action === 'settings') setDraft(undefined);
      setMessage(
        action === 'run'
          ? '已请求整理，将在前台任务结束后运行'
          : action === 'cancel'
            ? '本批已取消，待办保留至下次恢复'
            : '已更新',
      );
    } catch {
      setError('操作失败，请稍后重试。');
    } finally {
      setBusy(false);
    }
  };
  const opts = draft || data?.settings;
  const edit = (partial: Partial<Settings>) => opts && setDraft({ ...opts, ...partial });
  const filter = (s: string) => s.toLowerCase().includes(q.trim().toLowerCase());
  const p = data?.progress;
  const counts = data
    ? [
        data.insights.length,
        data.turns.filter((t) => t.quality === 'transient').length,
        data.proposals.filter((a) => a.status === 'pending').length,
        data.reports.length,
      ]
    : [];
  const upcoming =
    data &&
    [data.settings.light, data.settings.rem, data.settings.deep].find((m) => m * 60 > data.progress.idle);
  return (
    <dialog
      className="dream"
      aria-label="记忆整理"
      ref={dialog}
      onCancel={close}
      onKeyDown={(e) => e.stopPropagation()}
    >
      <header>
        <h2>
          <Moon size={19} /> 记忆整理 <small>Dreaming</small>
        </h2>
        <button onClick={close} aria-label="关闭记忆整理">
          <X size={18} />
        </button>
      </header>
      {error && <p role="alert">{error}</p>}
      {!data && !error && <p>正在读取整理状态…</p>}
      {data && opts && p && (
        <>
          <section className="dream-overview">
            <div className="dream-line">
              <strong>{p.paused ? '已暂停' : data.status}</strong>
              <div>
                <button disabled={busy} onClick={() => send(p.paused ? 'resume' : 'pause')}>
                  {p.paused ? <Play /> : <Pause />}
                  {p.paused ? '恢复' : '暂停'}
                </button>
                <button disabled={busy} onClick={() => send('cancel')}>
                  取消本批
                </button>
                <button disabled={busy} className="primary" onClick={() => send('run')}>
                  <Play />
                  立即整理
                </button>
              </div>
            </div>
            <div className="dream-stats">
              <span>
                累计空闲{' '}
                <b>
                  {Math.floor(p.idle / 60)} / {data.settings.deep} 分钟
                </b>
              </span>
              <span>
                今日模型调用{' '}
                <b>
                  {p.calls} / {data.settings.budget}
                </b>
              </span>
              <span>
                已标识轮次 <b>{data.processed}</b>
              </span>
              <span>
                待处理任务 <b>{data.pending}</b>
              </span>
            </div>
            <progress value={p.idle} max={data.settings.deep * 60} />
            <div className="dream-line">
              <small>
                {upcoming
                  ? '下一阶段还需 ' + Math.ceil(upcoming - p.idle / 60) + ' 分钟有效空闲'
                  : '已达到深睡阈值'}
                {data.next_retry ? ' · 下次重试 ' + new Date(data.next_retry).toLocaleTimeString() : ''} ·
                累计完成 {p.done}，失败 {p.failed}
              </small>
              <small role="status">{message}</small>
            </div>
          </section>
          <nav>
            {tabs.map((t, i) => (
              <button
                key={t}
                aria-pressed={i === tab}
                onClick={() => {
                  setTab(i);
                  setQ('');
                }}
              >
                {i === 4 && <SlidersHorizontal />}
                {t} {counts[i]}
              </button>
            ))}
          </nav>
          <main>
            {tab !== 4 && (
              <div className="dream-line">
                <input
                  value={q}
                  placeholder="筛选项目或内容"
                  type="search"
                  onChange={(e) => setQ(e.target.value)}
                />
                {tab === 0 && (
                  <button
                    onClick={() => {
                      onGraph(!show, data.insights);
                      close();
                    }}
                  >
                    <Network />
                    {show ? '隐藏图谱归纳节点' : '在图谱显示归纳节点'}
                  </button>
                )}
              </div>
            )}
            {tab === 0 && (
              <div className="dream-list">
                {[...data.insights]
                  .sort((a, b) => Number(b.id === focus) - Number(a.id === focus))
                  .filter((i) => filter(i.project + i.title + i.summary))
                  .map((i) => (
                    <article key={i.id}>
                      <small>
                        {i.project} · {categories[i.category]} · 自动归纳 ·{' '}
                        {new Date(i.generated_at).toLocaleDateString()}
                      </small>
                      <h3>{i.title}</h3>
                      <p>{i.summary}</p>
                      <details open={i.id === focus}>
                        <summary>
                          查看 {i.evidence.length} 条来源 · {i.model}
                        </summary>
                        {i.evidence.map((e) => (
                          <div key={e.memory_id}>
                            <p>“{e.quote}”</p>
                            <button onClick={() => onSource(e.memory_id)}>
                              <BookOpen />
                              来源记忆 · {e.session_id}
                            </button>
                          </div>
                        ))}
                      </details>
                    </article>
                  ))}
                <aside>暂无匹配的主题。开启记忆归纳后，同项目至少两场独立会话有相关记忆时可生成摘要。</aside>
              </div>
            )}
            {tab === 1 && (
              <div className="dream-list">
                {data.turns
                  .filter((t) => filter(t.project + t.preview + t.reason))
                  .map((t) => (
                    <article key={t.session + t.id}>
                      <small>
                        {t.project || '未分配项目'} · {t.reason} ·{' '}
                        {t.quality === 'transient' ? '默认排除' : '永久保留'} ·{' '}
                        {t.method === 'model' ? '模型' : t.method === 'rule' ? '规则' : '人工'}
                      </small>
                      <p>{t.preview}</p>
                      <button
                        disabled={busy}
                        onClick={() =>
                          send(t.quality === 'transient' ? 'retain' : 'transient', {
                            id: t.id,
                            session: t.session,
                            revision: t.revision,
                          })
                        }
                      >
                        <RotateCcw />
                        {t.quality === 'transient' ? '恢复并保留' : '标为临时'}
                      </button>
                      {t.method === 'manual' && (
                        <button
                          disabled={busy}
                          onClick={() =>
                            send('reset', { id: t.id, session: t.session, revision: t.revision })
                          }
                        >
                          恢复自动判断
                        </button>
                      )}
                    </article>
                  ))}
                <aside>暂无匹配的临时对话或人工标记。</aside>
              </div>
            )}
            {tab === 2 && (
              <div className="dream-list">
                {data.proposals
                  .filter((a) => filter(a.project + a.title + a.reason))
                  .map((a) => (
                    <article key={a.id}>
                      <small>
                        {a.project} · {a.reason} · {a.status === 'hidden' ? '已隐藏' : '待审核'}
                      </small>
                      <h3>{a.title}</h3>
                      <p>{a.text}</p>
                      {a.peer && <blockquote>对照记忆 · {a.peer}</blockquote>}
                      {a.status === 'hidden' ? (
                        <button disabled={busy} onClick={() => send('restore', { id: a.id })}>
                          恢复记忆
                        </button>
                      ) : (
                        <>
                          <button disabled={busy} onClick={() => send('ignore', { id: a.id })}>
                            忽略建议
                          </button>
                          <button disabled={busy} onClick={() => send('hide', { id: a.id })}>
                            确认隐藏此记忆
                          </button>
                        </>
                      )}
                    </article>
                  ))}
                <aside>没有需要处理的建议。仅手动确认后隐藏，原始记录始终保留。</aside>
              </div>
            )}
            {tab === 3 && (
              <div className="dream-list">
                {data.reports
                  .filter((r) => filter(r.project))
                  .map((r) => (
                    <article key={r.at + r.project}>
                      <small>{new Date(r.at).toLocaleString()} · 每周复盘</small>
                      <h3>{r.project}</h3>
                      <p>
                        新增 {r.added} 条记忆 · 待审核 {r.pending} 条
                      </p>
                      {r.decisions.length > 0 && <p>决策 · {r.decisions.join(' / ')}</p>}
                      {r.issues.length > 0 && <p>踩坑 · {r.issues.join(' / ')}</p>}
                      {!!r.resolved?.length && <p>已标明解决 · {r.resolved.join(' / ')}</p>}
                      {r.topics.length > 0 && <p>跨会话主题 · {r.topics.join(' / ')}</p>}
                    </article>
                  ))}
                <aside>每周首次进入深睡阶段时，生成各项目的变化报告。</aside>
              </div>
            )}
            {tab === 4 && (
              <section className="dream-form">
                <label>
                  <input
                    type="checkbox"
                    checked={opts.enabled}
                    onChange={(e) => edit({ enabled: e.target.checked })}
                  />{' '}
                  自动整理
                </label>
                <label>
                  <input
                    type="checkbox"
                    checked={opts.ac_only}
                    onChange={(e) => edit({ ac_only: e.target.checked })}
                  />{' '}
                  电池供电时仅快速整理
                </label>
                <div className="dream-stats">
                  {(['light', 'rem', 'deep', 'budget'] as const).map((key, i) => (
                    <label key={key}>
                      {['浅睡（分钟）', '归纳（分钟）', '深睡（分钟）', '每日模型调用上限'][i]}
                      <input
                        type="number"
                        min={key === 'budget' ? 0 : 1}
                        value={opts[key]}
                        onChange={(e) => edit({ [key]: Number(e.target.value) })}
                      />
                    </label>
                  ))}
                </div>
                <h3>模型与数据范围</h3>
                <p>
                  {data.configured
                    ? '当前模型 · ' + data.model + ' · ' + data.endpoint
                    : '请先在应用设置中配置模型。'}{' '}
                  自动整理只处理已采集的内容。脱敏无法保证去除所有敏感信息。
                </p>
                <label>
                  <input
                    disabled={!data.configured}
                    type="checkbox"
                    checked={opts.memories}
                    onChange={(e) => edit({ memories: e.target.checked, projects: [] })}
                  />{' '}
                  允许将已抽取的记忆发送至当前模型归纳、复核
                </label>
                <p>另选允许发送脱敏问答片段的项目，用于识别简单问答。未选项目不会因整理而发送原文。</p>
                {projects.map((project) => (
                  <label key={project}>
                    <input
                      type="checkbox"
                      disabled={!opts.memories}
                      checked={opts.projects.includes(project)}
                      onChange={(e) =>
                        edit({
                          projects: e.target.checked
                            ? [...opts.projects, project]
                            : opts.projects.filter((p) => p !== project),
                        })
                      }
                    />
                    {project}
                  </label>
                ))}
                <div>
                  <button
                    className="primary"
                    disabled={busy || !draft}
                    onClick={() => send('settings', { settings: opts })}
                  >
                    保存整理设置
                  </button>
                </div>
              </section>
            )}
          </main>
        </>
      )}
    </dialog>
  );
}
