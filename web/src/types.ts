export type MemoryKind = 'decision' | 'pitfall' | 'convention' | 'preference' | 'todo';

export interface MemoryRevision {
  timestamp: number;
  action: string;
  previous_title: string;
  previous_content: string;
  source_session_id?: string | null;
}

export interface Memory {
  id: string;
  kind: MemoryKind;
  title: string;
  content: string;
  project: string;
  tags: string[];
  status: 'active' | 'superseded';
  superseded_by?: string | null;
  supersedes?: string | null;
  source_session_id?: string | null;
  created_at: number;
  updated_at: number;
  history: MemoryRevision[];
  score?: number;
}

export interface Session {
  id: string;
  source?: string;
  external_id?: string | null;
  project: string;
  cwd: string;
  title: string;
  summary: string;
  status: string;
  started_at: number;
  updated_at: number;
  ended_at?: number | null;
  message_count: number;
}

export interface GraphNode {
  id: string;
  kind: MemoryKind;
  title: string;
  content: string;
  project: string;
  tags: string[];
  status: 'active' | 'superseded';
  source_session_id?: string | null;
  supersedes?: string | null;
  superseded_by?: string | null;
  created_at: number;
  updated_at: number;
  degree: number;
}

export type EdgeKind = 'evidence' | 'supersedes' | 'same_session' | 'shared_tag' | 'similarity' | 'semantic';

export interface GraphEdge {
  source_updated_at?: number;
  target_updated_at?: number;
  semantic?: {
    relation?: {
      source: string;
      target: string;
      source_quote: string;
      target_quote: string;
      status: 'unverified';
      kind: 'solves' | 'depends_on' | 'supports';
      confidence: number;
    };
    concept: string;
    evidence: [string, string];
    status: 'inferred' | 'confirmed';
    direction: 'undirected';
    similarity: number;
    version: string;
  };
  id: string;
  source: string;
  target: string;
  kind: EdgeKind;
  weight: number;
  label: string;
}

export interface GraphData {
  nodes: GraphNode[];
  edges: GraphEdge[];
  projects: string[];
  demo: boolean;
}

export interface QueryHopNode {
  id: string;
  hop: number;
  score: number;
}

export interface QueryActiveEdge {
  id: string;
  from: string;
  to: string;
  hop: number;
  label: string;
  kind: EdgeKind;
  weight: number;
}

export interface GraphQueryResult {
  query: string;
  focus_id?: string | null;
  seeds: string[];
  nodes: QueryHopNode[];
  edges: QueryActiveEdge[];
}

export interface MemoryDetailResponse {
  memory: Memory;
  related: Memory[];
  source_session?: Session | null;
  source_messages: Array<{
    id: string;
    role: string;
    content: string;
    created_at: number;
  }>;
  demo: boolean;
}

export interface HealthResponse {
  embedding?: {
    state: 'disabled' | 'invalid' | 'indexing' | 'degraded' | 'ready';
    indexed: number;
    queries: boolean;
    relations: boolean;
  };
  status: string;
  name: string;
  version: string;
  port: number;
  search_mode: string;
  llm: {
    base_url: string;
    model: string;
    api_key_masked: string;
    max_tokens: number;
    embedding_model?: string;
    configured: boolean;
  };
  counts: {
    memories_active: number;
    memories_superseded: number;
    sessions: number;
    pending_jobs: number;
  };
}

export interface SettingsResponse {
  host: string;
  port: number;
  data_dir: string;
  llm: {
    base_url: string;
    model: string;
    api_key_masked: string;
    api_key_set: boolean;
    embedding_model?: string;
    max_tokens: number;
    configured: boolean;
  };
}

export interface DiscoveredSession {
  source: string;
  external_id: string;
  title: string;
  project: string;
  cwd: string;
  started_at: number;
  updated_at: number;
  message_count_hint: number;
  already_imported: boolean;
}

export interface SourceScanSummary {
  source: string;
  display_name: string;
  available: boolean;
  detected_path?: string | null;
  total_found: number;
  new_count: number;
  already_imported_count: number;
  note?: string | null;
  preview: DiscoveredSession[];
}

export interface ScanResult {
  sources: SourceScanSummary[];
  total_new: number;
  total_found: number;
}

export interface ImportRunState {
  run_id: string;
  status: 'idle' | 'running' | 'completed' | 'cancelled' | 'failed';
  total: number;
  processed: number;
  imported: number;
  skipped: number;
  failed: number;
  current_title: string;
  errors: string[];
}

export const KIND_META: Record<
  MemoryKind,
  { label: string; color: string; glow: string; softBg: string; border: string; text: string }
> = {
  decision: {
    label: '决策',
    color: '#4F46E5',
    glow: 'rgba(79, 70, 229, 0.34)',
    softBg: '#EEF2FF',
    border: '#C7D2FE',
    text: '#3730A3',
  },
  pitfall: {
    label: '踩坑',
    color: '#E11D48',
    glow: 'rgba(225, 29, 72, 0.32)',
    softBg: '#FFF1F2',
    border: '#FECDD3',
    text: '#9F1239',
  },
  convention: {
    label: '约定',
    color: '#0D9488',
    glow: 'rgba(13, 148, 136, 0.32)',
    softBg: '#F0FDFA',
    border: '#99F6E4',
    text: '#115E59',
  },
  preference: {
    label: '偏好',
    color: '#D97706',
    glow: 'rgba(217, 119, 6, 0.32)',
    softBg: '#FFFBEB',
    border: '#FDE68A',
    text: '#92400E',
  },
  todo: {
    label: '待办',
    color: '#7C3AED',
    glow: 'rgba(124, 58, 237, 0.32)',
    softBg: '#F5F3FF',
    border: '#DDD6FE',
    text: '#5B21B6',
  },
};

export const PROJECT_PALETTE = [
  { fill: 'rgba(99, 102, 241, 0.075)', stroke: 'rgba(99, 102, 241, 0.18)', text: '#4338CA' },
  { fill: 'rgba(13, 148, 136, 0.075)', stroke: 'rgba(13, 148, 136, 0.18)', text: '#0F766E' },
  { fill: 'rgba(217, 119, 6, 0.075)', stroke: 'rgba(217, 119, 6, 0.18)', text: '#B45309' },
  { fill: 'rgba(225, 29, 72, 0.068)', stroke: 'rgba(225, 29, 72, 0.16)', text: '#BE123C' },
  { fill: 'rgba(124, 58, 237, 0.075)', stroke: 'rgba(124, 58, 237, 0.18)', text: '#6D28D9' },
];

export interface UpdateState {
  status:
    | 'idle'
    | 'checking'
    | 'available'
    | 'up_to_date'
    | 'downloading'
    | 'verifying'
    | 'applying'
    | 'restarting'
    | 'error';
  current_version: string;
  latest_version: string | null;
  release_notes: string | null;
  release_url: string | null;
  asset_name: string | null;
  asset_url: string | null;
  sha256_url: string | null;
  downloaded_bytes: number;
  total_bytes: number | null;
  error: string | null;
  last_checked_at: number | null;
  auto_check: boolean;
}
