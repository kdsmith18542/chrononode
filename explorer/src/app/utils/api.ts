export interface ChronoTx {
  tx_hash: string;
  sender: string;
  recipient: string;
  amount: number;
  nonce: number;
  payload: string;
  gas_limit: number;
  gas_used: number;
  extra_data?: string;
}

export interface ChronoEvent {
  event_type: string;
  emitter: string;
  tx_index: number;
  event_index: number;
  payload: string;
}

export interface ChronoBlock {
  schema_version: number;
  chain_id: string;
  height: number;
  block_hash: string;
  prev_hash: string;
  timestamp: number;
  block_model: string;
  hash_algorithm: string;
  transactions: ChronoTx[];
  events: ChronoEvent[];
  /** API list/summary responses may only carry counts instead of full arrays. */
  tx_count?: number;
  event_count?: number;
  extra_data?: string;
}

export interface ChainInfo {
  chain_id: string;
  display_name: string;
}

const API_BASE = process.env.NEXT_PUBLIC_CHRONONODE_API || 'http://localhost:8080';

/** Thrown when the ChronoNode REST API is unreachable. Callers must surface
 *  this to the user (error banner) — never substitute synthetic data. */
export class ApiOfflineError extends Error {
  constructor(message: string) {
    super(`ChronoNode API offline: ${message}. Is the node running at ${API_BASE}?`);
    this.name = 'ApiOfflineError';
  }
}

// Real-data fetch helpers below. When the REST API is offline they throw
// ApiOfflineError so the UI shows an error banner instead of fake data.
// (A previous revision shipped a charCodeAt-derived mock block generator here;
// it was deleted — no UI data path may synthesize blocks, hashes, or balances.)

export async function fetchChains(): Promise<ChainInfo[]> {
  try {
    const res = await fetch(`${API_BASE}/v1/chains`);
    if (res.ok) {
      const data = await res.json();
      return data;
    }
    throw new ApiOfflineError(`GET /v1/chains returned HTTP ${res.status}`);
  } catch (e) {
    if (e instanceof ApiOfflineError) throw e;
    throw new ApiOfflineError(`GET /v1/chains failed (${e})`);
  }
}

export async function fetchBlock(chainId: string, height: number): Promise<ChronoBlock> {
  try {
    const res = await fetch(`${API_BASE}/v1/chains/${chainId}/blocks/${height}`);
    if (res.ok) {
      const data = await res.json();
      // Translate raw hashes if they are binary arrays to hex strings
      if (Array.isArray(data.block_hash)) {
        data.block_hash = '0x' + Buffer.from(data.block_hash).toString('hex');
      }
      return normalizeBlock(data);
    }
    throw new ApiOfflineError(`GET block ${chainId}@${height} returned HTTP ${res.status}`);
  } catch (e) {
    if (e instanceof ApiOfflineError) throw e;
    throw new ApiOfflineError(`GET block ${chainId}@${height} failed (${e})`);
  }
}

/// Summary responses omit tx/event arrays and carry counts only. Normalize so
/// every page can safely read `.transactions` / `.events` without crashing.
function normalizeBlock(data: any): ChronoBlock {
  return {
    ...data,
    transactions: Array.isArray(data.transactions) ? data.transactions : [],
    events: Array.isArray(data.events) ? data.events : [],
  };
}

export async function fetchBlockByHash(chainId: string, hash: string): Promise<ChronoBlock> {
  try {
    const res = await fetch(`${API_BASE}/v1/chains/${chainId}/blocks/hash/${hash}`);
    if (res.ok) {
      const data = await res.json();
      return normalizeBlock(data);
    }
    throw new ApiOfflineError(`GET block ${chainId}#${hash} returned HTTP ${res.status}`);
  } catch (e) {
    if (e instanceof ApiOfflineError) throw e;
    throw new ApiOfflineError(`GET block ${chainId}#${hash} failed (${e})`);
  }
}

export async function fetchTxsByAddress(chainId: string, address: string): Promise<ChronoTx[]> {
  try {
    // Try sender and recipient endpoints, merge
    const [senderRes, recipientRes] = await Promise.all([
      fetch(`${API_BASE}/v1/chains/${chainId}/txs/sender/${address}`),
      fetch(`${API_BASE}/v1/chains/${chainId}/txs/recipient/${address}`)
    ]);
    
    let txs: ChronoTx[] = [];
    if (senderRes.ok) txs = txs.concat(await senderRes.json());
    if (recipientRes.ok) txs = txs.concat(await recipientRes.json());
    
    if (txs.length > 0) return txs;
    throw new ApiOfflineError(
      `GET txs for ${address} on ${chainId} returned no results (sender/recipient endpoints HTTP ${senderRes.status}/${recipientRes.status})`
    );
  } catch (e) {
    if (e instanceof ApiOfflineError) throw e;
    throw new ApiOfflineError(`GET txs for ${address} on ${chainId} failed (${e})`);
  }
}

export async function fetchStats(chainId: string) {
  try {
    const res = await fetch(`${API_BASE}/graphql`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        query: `query { stats(chainId: "${chainId}") }`
      })
    });
    if (res.ok) {
      const data = await res.json();
      const stats = data.data?.stats;
      if (stats != null) {
        // API returns stats as an object; older builds returned a JSON string.
        return typeof stats === 'string' ? JSON.parse(stats) : stats;
      }
    } else {
      // Error responses may be plain text; read them without assuming JSON.
      const text = (await res.text()).slice(0, 200).trim();
      throw new ApiOfflineError(
        `stats query for ${chainId} returned HTTP ${res.status}${text ? `: ${text}` : ''}`
      );
    }
    throw new ApiOfflineError(`stats query for ${chainId} returned no stats`);
  } catch (e) {
    if (e instanceof ApiOfflineError) throw e;
    throw new ApiOfflineError(`stats query for ${chainId} failed (${e})`);
  }
}

export interface AttestationEntry {
  chain_id: string;
  address: string;
  dormant_since_block: number;
  baals_tx_hash: string | null;
  status: string;
  submitted_at: number | null;
}

export async function fetchAttestations(chainId: string): Promise<AttestationEntry[]> {
  try {
    const res = await fetch(`${API_BASE}/v1/attestations?chain_id=${encodeURIComponent(chainId)}`);
    if (res.ok) {
      return await res.json();
    }
  } catch (e) {
    console.warn("REST API offline, using empty attestations: ", e);
  }
  return [];
}

export async function verifyProof(proofJson: string): Promise<{ valid: boolean; reason?: string }> {
  const res = await fetch(`${API_BASE}/v1/proofs/verify`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: proofJson,
  });
  const data = await res.json();
  return data;
}
