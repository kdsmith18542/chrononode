'use client';

import { useState, useEffect } from 'react';
import Link from 'next/link';
import { useParams } from 'next/navigation';

const API_BASE = process.env.NEXT_PUBLIC_CHRONONODE_API || 'http://localhost:8080';

interface LastSeen {
  chain_id: string;
  address: string;
  last_block_height: number | null;
  last_tx_hash: string | null;
}

export default function LastSeenPage() {
  const params = useParams();
  const chainId = (params?.chainId as string) || '';
  const address = (params?.address as string) || '';

  const [data, setData] = useState<LastSeen | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!chainId || !address) return;
    async function load() {
      try {
        setLoading(true);
        setError(null);
        const res = await fetch(
          `${API_BASE}/v1/chains/${encodeURIComponent(chainId)}/addresses/${encodeURIComponent(address)}/last-seen`
        );
        if (!res.ok) throw new Error(`GET last-seen returned HTTP ${res.status}`);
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
        <p style={{ color: 'var(--text-secondary)' }}>Querying last active records...</p>
      </div>
    );
  }

  return (
    <div style={styles.container}>
      <div style={styles.breadcrumb}>
        <Link href="/proofs" style={styles.breadLink}>Dashboard</Link>
        <span>/</span>
        <Link href="/proofs/chains" style={styles.breadLink}>Chains</Link>
        <span>/</span>
        <Link href={`/proofs/addresses/${chainId}/${address}`} style={styles.breadLink}>{address.slice(0, 8)}...</Link>
        <span>/</span>
        <span style={styles.breadCurrent}>Last Seen Status</span>
      </div>

      <div style={styles.header}>
        <span style={styles.badge}>{chainId.toUpperCase()}</span>
        <h1 style={styles.title} className="code-font">{address.slice(0, 16)}...</h1>
        <p style={styles.subtitle}>Audit trail of last activity recorded in index archives.</p>
      </div>

      {error && (
        <div style={styles.errorBanner} role="alert">
          <strong>ChronoNode API unreachable — showing no data (nothing below is real).</strong>
          <div style={{ marginTop: '6px', fontSize: '13px' }}>{error}</div>
        </div>
      )}

      <div style={styles.card} className="glass-panel">
        <h3 style={styles.cardTitle}>Last Active Record Details</h3>
        <div style={styles.infoList}>
          <div style={styles.infoRow}>
            <span>Last Active Block Height</span>
            <span className="code-font" style={styles.val}>
              {data?.last_block_height != null ? `#${data.last_block_height.toLocaleString()}` : '—'}
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Transaction Reference Hash</span>
            <span className="code-font" style={{ ...styles.val, color: 'var(--accent-blue)' }}>
              {data?.last_tx_hash ?? '—'}
            </span>
          </div>
          <div style={styles.infoRow}>
            <span>Ledger Type</span>
            <span style={styles.val}>{chainId === 'bitcoin' ? 'UTXO Ledger Entry' : 'Account State Modification'}</span>
          </div>
          <div style={styles.infoRow}>
            <span>Index Status</span>
            <span style={styles.val}>
              {data?.last_block_height != null ? 'Address observed in archive' : 'No activity recorded for this address'}
            </span>
          </div>
        </div>
      </div>

      <div style={styles.card} className="glass-panel">
        <h3 style={styles.cardTitle}>Verifiable Proof Proof-of-Dormancy</h3>
        <p style={{ color: 'var(--text-secondary)', fontSize: '14px', marginBottom: '16px', lineHeight: '1.5' }}>
          Dormancy eligibility is derived from live index data — open the dormancy proof to see the current on-chain state.
        </p>
        <Link href={`/proofs/addresses/${chainId}/${address}/dormancy`} className="glow-btn">
          View Dormancy Proof
        </Link>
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
    backgroundColor: 'rgba(59, 130, 246, 0.08)',
    border: '1px solid rgba(59, 130, 246, 0.2)',
    color: 'var(--accent-blue)',
    fontSize: '11px',
    fontWeight: 700,
    padding: '3px 8px',
    borderRadius: '4px',
    display: 'inline-block',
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
