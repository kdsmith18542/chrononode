'use client';

import { useState, useEffect } from 'react';
import Link from 'next/link';
import { useParams } from 'next/navigation';

const API_BASE = process.env.NEXT_PUBLIC_CHRONONODE_API || 'http://localhost:8080';

interface DormancyStatus {
  chain_id: string;
  address: string;
  status: string;
  dormant_since_block: number | null;
  threshold_blocks: number | null;
  determined_at_block: number | null;
  last_block_height: number | null;
  last_tx_hash: string | null;
}

export default function AddressDormancyProofPage() {
  const params = useParams();
  const chainId = (params?.chainId as string) || '';
  const address = (params?.address as string) || '';

  const [data, setData] = useState<DormancyStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!chainId || !address) return;
    async function load() {
      try {
        setLoading(true);
        setError(null);
        const res = await fetch(
          `${API_BASE}/v1/chains/${encodeURIComponent(chainId)}/addresses/${encodeURIComponent(address)}/dormancy`
        );
        if (!res.ok) throw new Error(`GET dormancy status returned HTTP ${res.status}`);
        setData(await res.json());
      } catch (e: any) {
        // API offline: surface it loudly, never render synthetic data.
        setError(e?.message ?? 'Failed to load data from the ChronoNode API');
        setData(null);
      } finally {
        setLoading(false);
      }
    }
    load();
  }, [chainId, address]);

  if (loading) {
    return (
      <div style={styles.centerContainer}>
        <div style={styles.loader}></div>
        <p style={{ color: 'var(--text-secondary)' }}>Loading dormancy proof details...</p>
      </div>
    );
  }

  const isDormant = data?.status === 'dormant';

  return (
    <div style={styles.container}>
      <div style={styles.breadcrumb}>
        <Link href="/proofs" style={styles.breadLink}>Dashboard</Link>
        <span>/</span>
        <Link href="/proofs/chains" style={styles.breadLink}>Chains</Link>
        <span>/</span>
        <Link href={`/proofs/addresses/${chainId}/${address}`} style={styles.breadLink}>{address.slice(0, 8)}...</Link>
        <span>/</span>
        <span style={styles.breadCurrent}>Dormancy Proof</span>
      </div>

      <div style={styles.header}>
        <span style={{ ...styles.badge, ...(isDormant ? styles.badgeReady : styles.badgeIdle) }}>
          {isDormant ? 'DORMANT (INDEX STATE)' : error ? 'UNKNOWN — API OFFLINE' : 'ACTIVE (INDEX STATE)'}
        </span>
        <h1 style={styles.title} className="code-font">{address.slice(0, 16)}...</h1>
        <p style={styles.subtitle}>Verifiable dormancy state attestation for RewardDistributor minting eligibility.</p>
      </div>

      {error && (
        <div style={styles.errorBanner} role="alert">
          <strong>ChronoNode API unreachable — showing no data (nothing below is real).</strong>
          <div style={{ marginTop: '6px', fontSize: '13px' }}>{error}</div>
        </div>
      )}

      <div style={styles.card} className="glass-panel">
        <h3 style={styles.cardTitle}>Dormancy Audit Specs (live index data)</h3>
        <div style={styles.infoList}>
          <div style={styles.infoRow}>
            <span>Status</span>
            <span style={styles.val}>{data?.status ?? '—'}</span>
          </div>
          <div style={styles.infoRow}>
            <span>Dormant Since Block</span>
            <span className="code-font" style={styles.val}>
              {data?.dormant_since_block != null ? `#${data.dormant_since_block.toLocaleString()}` : '—'}
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Threshold Blocks</span>
            <span style={styles.val}>
              {data?.threshold_blocks != null ? data.threshold_blocks.toLocaleString() : '—'}
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Determined At Block</span>
            <span className="code-font" style={styles.val}>
              {data?.determined_at_block != null ? `#${data.determined_at_block.toLocaleString()}` : '—'}
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Last Active Block</span>
            <span className="code-font" style={styles.val}>
              {data?.last_block_height != null ? `#${data.last_block_height.toLocaleString()}` : '—'}
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Last Transaction Hash</span>
            <span className="code-font" style={{ ...styles.val, color: 'var(--accent-blue)' }}>
              {data?.last_tx_hash ?? '—'}
            </span>
          </div>
        </div>
      </div>

      <div style={styles.card} className="glass-panel">
        <h3 style={styles.cardTitle}>Raw Index Payload</h3>
        <pre className="code-font" style={styles.console}>
{JSON.stringify(
  {
    proof_type: 'DormancyStatus',
    chain_id: chainId,
    target_address: address,
    ...(data ?? {}),
  },
  null,
  2
)}
        </pre>
      </div>

      <div style={styles.card} className="glass-panel">
        <h3 style={styles.cardTitle}>Cross-Chain Attestation Pipeline</h3>
        <div style={styles.infoList}>
          <div style={styles.infoRow}>
            <span>Attestation Records</span>
            <span style={styles.val}>
              <Link href={`/proofs/attestations?chain=${encodeURIComponent(chainId)}`} style={{ color: 'var(--accent-blue)' }}>
                View attestations for {chainId || 'this chain'}
              </Link>
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Last-Seen Trail</span>
            <span style={styles.val}>
              <Link href={`/proofs/addresses/${chainId}/${address}/last-seen`} style={{ color: 'var(--accent-blue)' }}>
                View last-seen audit trail
              </Link>
            </span>
          </div>
        </div>
      </div>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  container: {
    display: 'flex',
    flexDirection: 'column',
    gap: '24px',
  },
  breadcrumb: {
    display: 'flex',
    alignItems: 'center',
    gap: '10px',
    fontSize: '14px',
    color: 'var(--text-secondary)',
  },
  breadLink: {
    color: 'var(--text-secondary)',
  },
  breadCurrent: {
    color: 'var(--text-primary)',
    fontWeight: 600,
  },
  header: {
    marginBottom: '8px',
  },
  title: {
    fontSize: '28px',
    fontWeight: 800,
    marginTop: '8px',
    fontFamily: 'var(--font-display)',
  },
  subtitle: {
    fontSize: '14px',
    color: 'var(--text-secondary)',
    marginTop: '4px',
  },
  badge: {
    border: '1px solid',
    fontSize: '11px',
    fontWeight: 700,
    padding: '3px 8px',
    borderRadius: '4px',
    display: 'inline-block',
  },
  badgeReady: {
    backgroundColor: 'rgba(16, 185, 129, 0.08)',
    borderColor: 'rgba(16, 185, 129, 0.2)',
    color: 'var(--accent-green)',
  },
  badgeIdle: {
    backgroundColor: 'rgba(148, 163, 184, 0.08)',
    borderColor: 'rgba(148, 163, 184, 0.25)',
    color: 'var(--text-secondary)',
  },
  errorBanner: {
    backgroundColor: 'rgba(239, 68, 68, 0.08)',
    border: '1px solid rgba(239, 68, 68, 0.4)',
    color: '#fca5a5',
    padding: '16px 20px',
    borderRadius: '10px',
    marginBottom: '20px',
    fontSize: '14px',
  },
  card: {
    padding: '24px',
    backgroundColor: 'var(--bg-card)',
  },
  cardTitle: {
    fontSize: '18px',
    fontWeight: 700,
    marginBottom: '16px',
  },
  infoList: {
    display: 'flex',
    flexDirection: 'column',
    gap: '12px',
  },
  infoRow: {
    display: 'flex',
    justifyContent: 'space-between',
    fontSize: '14px',
    color: 'var(--text-secondary)',
    borderBottom: '1px solid rgba(255, 255, 255, 0.03)',
    paddingBottom: '8px',
  },
  val: {
    color: 'var(--text-primary)',
    fontWeight: 500,
  },
  console: {
    backgroundColor: '#05070c',
    border: '1px solid rgba(255, 255, 255, 0.05)',
    borderRadius: '10px',
    padding: '16px',
    color: '#34d399',
    fontSize: '12px',
    whiteSpace: 'pre-wrap',
    overflowX: 'auto',
    lineHeight: '1.5',
  },
  centerContainer: {
    display: 'flex',
    flexDirection: 'column',
    alignItems: 'center',
    justifyContent: 'center',
    padding: '120px 24px',
    textAlign: 'center',
  },
  loader: {
    width: '40px',
    height: '40px',
    border: '3px solid rgba(255, 255, 255, 0.05)',
    borderTopColor: 'var(--accent-blue)',
    borderRadius: '50%',
    animation: 'spin 1s linear infinite',
  }
};
