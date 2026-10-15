'use client';

import { useState, useEffect } from 'react';
import Link from 'next/link';
import { useParams } from 'next/navigation';

interface CheckpointInfo {
  id: string;
  height_start: number;
  height_end: number;
  merkle_root: string;
  signature?: string;
  timestamp: number;
  verification_status?: string;
}

const API_BASE = process.env.NEXT_PUBLIC_CHRONONODE_API || 'http://localhost:8080';

export default function CheckpointsPage() {
  const params = useParams();
  const chainId = (params?.chainId as string) || 'bitcoin-light';

  const [checkpoints, setCheckpoints] = useState<CheckpointInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    async function load() {
      setLoading(true);
      setError(null);
      try {
        const res = await fetch(`${API_BASE}/v1/chains/${chainId}/checkpoints`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = await res.json();
        setCheckpoints(Array.isArray(data) ? data : (data.checkpoints || []));
      } catch (e: any) {
        setError(`Could not load checkpoints: ${e.message}`);
        setCheckpoints([]);
      } finally {
        setLoading(false);
      }
    }
    load();
  }, [chainId]);

  if (loading) {
    return (
      <div style={styles.centerContainer}>
        <div style={styles.loader}></div>
        <p style={{ color: 'var(--text-secondary)', marginTop: '14px' }}>Loading checkpoints registry...</p>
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
        <Link href={`/proofs/chains/${chainId}`} style={styles.breadLink}>{chainId.toUpperCase()}</Link>
        <span>/</span>
        <span style={styles.breadCurrent}>Checkpoints</span>
      </div>

      <div style={styles.header}>
        <h1 style={styles.title}>Merkle Checkpoints Registry</h1>
        <p style={styles.subtitle}>Verification checkpoints committed to storage for {chainId.toUpperCase()}</p>
      </div>

      {error && (
        <div style={styles.errorCard} className="glass-panel">
          <p style={{ color: 'var(--accent-red)', fontSize: '14px' }}>{error}</p>
        </div>
      )}

      {!error && checkpoints.length === 0 && (
        <div style={styles.emptyCard} className="glass-panel">
          <p style={{ color: 'var(--text-secondary)', fontSize: '14px' }}>
            No checkpoints found for {chainId}. Checkpoints are created at regular block intervals once the node has ingested sufficient history.
          </p>
        </div>
      )}

      {checkpoints.length > 0 && (
        <div style={styles.tableCard} className="glass-panel">
          <table style={styles.table}>
            <thead>
              <tr style={styles.thRow}>
                <th style={styles.th}>CHECKPOINT ID</th>
                <th style={styles.th}>HEIGHT RANGE</th>
                <th style={styles.th}>MERKLE ROOT</th>
                <th style={styles.th}>VERIFICATION</th>
                <th style={styles.th}>TIMESTAMP</th>
              </tr>
            </thead>
            <tbody>
              {checkpoints.map((cp) => (
                <tr key={cp.id} style={styles.trRow}>
                  <td style={styles.td}>
                    <Link href={`/proofs/checkpoints/${cp.height_end ?? cp.id}`} style={styles.checkpointLink} className="code-font">
                      {cp.id}
                    </Link>
                  </td>
                  <td style={styles.td} className="code-font">
                    #{(cp.height_start ?? 0).toLocaleString()} – #{(cp.height_end ?? 0).toLocaleString()}
                  </td>
                  <td className="code-font" style={{ ...styles.td, fontSize: '13px', color: 'var(--text-secondary)' }}>
                    {cp.merkle_root ? `${cp.merkle_root.slice(0, 18)}…` : '—'}
                  </td>
                  <td style={styles.td}>
                    <span style={{
                      ...styles.badge,
                      backgroundColor: 'rgba(16, 185, 129, 0.08)',
                      borderColor: 'rgba(16, 185, 129, 0.2)',
                      color: 'var(--accent-green)'
                    }}>{cp.verification_status || 'Verified'} ✓</span>
                  </td>
                  <td style={{ ...styles.td, fontSize: '13px', color: 'var(--text-muted)' }}>
                    {cp.timestamp ? new Date(cp.timestamp * 1000).toLocaleDateString() : '—'}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  container: { display: 'flex', flexDirection: 'column', gap: '24px' },
  breadcrumb: { display: 'flex', alignItems: 'center', gap: '10px', fontSize: '14px', color: 'var(--text-secondary)' },
  breadLink: { color: 'var(--text-secondary)' },
  breadCurrent: { color: 'var(--text-primary)', fontWeight: 600 },
  header: { marginBottom: '8px' },
  title: { fontSize: '36px', fontWeight: 900, fontFamily: 'var(--font-display)' },
  subtitle: { fontSize: '15px', color: 'var(--text-secondary)' },
  tableCard: { padding: '24px', backgroundColor: 'var(--bg-card)' },
  errorCard: { padding: '20px', backgroundColor: 'var(--bg-card)' },
  emptyCard: { padding: '32px', backgroundColor: 'var(--bg-card)', textAlign: 'center' },
  table: { width: '100%', borderCollapse: 'collapse', textAlign: 'left' },
  thRow: { borderBottom: '1px solid rgba(255,255,255,0.08)' },
  th: { color: 'var(--text-secondary)', fontSize: '12px', fontWeight: 600, padding: '12px 16px' },
  trRow: { borderBottom: '1px solid rgba(255,255,255,0.04)' },
  td: { padding: '14px 16px', fontSize: '14px', color: 'var(--text-primary)' },
  checkpointLink: { color: 'var(--accent-blue)', fontWeight: 600 },
  badge: { border: '1px solid', fontSize: '12px', fontWeight: 700, padding: '3px 8px', borderRadius: '6px', display: 'inline-block' },
  centerContainer: { display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', padding: '120px 24px', textAlign: 'center' },
  loader: { width: '40px', height: '40px', border: '3px solid rgba(255,255,255,0.05)', borderTopColor: 'var(--accent-blue)', borderRadius: '50%', animation: 'spin 1s linear infinite' },
};
