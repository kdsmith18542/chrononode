'use client';

import { useState, useEffect } from 'react';
import Link from 'next/link';
import { useParams } from 'next/navigation';

interface CheckpointDetail {
  id: string;
  chain_id?: string;
  height_start?: number;
  height_end?: number;
  merkle_root?: string;
  signature?: string;
  signer_pubkey?: string;
  timestamp?: number;
  tx_count?: number;
  size_bytes?: number;
  arweave_tx_id?: string;
  zk_proof?: string;
  public_inputs?: Record<string, unknown>;
  verification_key?: string;
}

const API_BASE = process.env.NEXT_PUBLIC_CHRONONODE_API || 'http://localhost:8080';

export default function CheckpointPage() {
  const params = useParams();
  const idStr = params?.id as string || '';

  const [loading, setLoading] = useState(true);
  const [checkpoint, setCheckpoint] = useState<CheckpointDetail | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!idStr) return;
    async function load() {
      setLoading(true);
      setError(null);
      try {
        // Try by ID directly, then by height
        const res = await fetch(`${API_BASE}/v1/checkpoints/${idStr}`);
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const data = await res.json();
        setCheckpoint(data);
      } catch (e: any) {
        setError(`Checkpoint not found: ${e.message}`);
      } finally {
        setLoading(false);
      }
    }
    load();
  }, [idStr]);

  if (loading) {
    return (
      <div style={styles.centerContainer}>
        <div style={styles.loader}></div>
        <p style={{ color: 'var(--text-secondary)', marginTop: '14px' }}>Loading checkpoint {idStr}...</p>
      </div>
    );
  }

  if (error || !checkpoint) {
    return (
      <div style={styles.container}>
        <div style={styles.breadcrumb}>
          <Link href="/proofs" style={styles.breadLink}>Dashboard</Link>
          <span>/</span>
          <span style={styles.breadCurrent}>Checkpoint {idStr}</span>
        </div>
        <div style={styles.errorBanner} role="alert">
          <strong>ChronoNode API unreachable — showing no data (nothing below is real).</strong>
          <div style={{ marginTop: '6px', fontSize: '13px' }}>{error || 'Checkpoint not found'}</div>
        </div>
      </div>
    );
  }

  const proofJson = checkpoint.zk_proof || checkpoint.public_inputs
    ? JSON.stringify({
        public_inputs: checkpoint.public_inputs,
        verification_key: checkpoint.verification_key,
        zk_proof: checkpoint.zk_proof,
      }, null, 2)
    : null;

  return (
    <div style={styles.container}>
      <div style={styles.breadcrumb}>
        <Link href="/proofs" style={styles.breadLink}>Dashboard</Link>
        <span>/</span>
        <span style={styles.breadCurrent}>Checkpoint {checkpoint.id}</span>
      </div>

      <div style={styles.header}>
        <h1 style={styles.title}>
          Checkpoint <span style={{ color: 'var(--accent-cyan)' }}>{checkpoint.id}</span>
        </h1>
        {/* Badge reflects attached evidence only — a ZK proof here is
            "attached", not independently re-verified; use Verify to check it. */}
        <span style={{
          ...styles.statusBadge,
          ...(checkpoint.zk_proof
            ? {}
            : checkpoint.signature
              ? { backgroundColor: 'rgba(59,130,246,0.12)', borderColor: 'rgba(59,130,246,0.25)', color: 'var(--accent-blue)' }
              : { backgroundColor: 'rgba(148,163,184,0.12)', borderColor: 'rgba(148,163,184,0.25)', color: 'var(--text-secondary)' }),
        }}>
          {checkpoint.zk_proof ? 'ZK Proof Attached' : checkpoint.signature ? 'Signed (ed25519)' : 'Unsigned'}
        </span>
      </div>

      <div style={styles.twoColumnLayout}>
        <div style={styles.leftCol}>
          <div style={styles.detailCard} className="glass-panel">
            <h3>Checkpoint Details</h3>
            {checkpoint.merkle_root && (
              <div style={styles.row}>
                <span style={styles.label}>Merkle Root</span>
                <span style={{ ...styles.value, color: 'var(--accent-blue)' }} className="code-font">
                  {checkpoint.merkle_root.slice(0, 24)}…
                </span>
              </div>
            )}
            {checkpoint.height_end !== undefined && (
              <div style={styles.row}>
                <span style={styles.label}>Height Range</span>
                <span style={styles.value}>
                  #{(checkpoint.height_start ?? 0).toLocaleString()} – #{checkpoint.height_end.toLocaleString()}
                </span>
              </div>
            )}
            {checkpoint.chain_id && (
              <div style={styles.row}>
                <span style={styles.label}>Chain</span>
                <span style={styles.value}>{checkpoint.chain_id}</span>
              </div>
            )}
            {checkpoint.tx_count !== undefined && (
              <div style={styles.row}>
                <span style={styles.label}>Transactions</span>
                <span style={styles.value}>{checkpoint.tx_count.toLocaleString()}</span>
              </div>
            )}
            {checkpoint.size_bytes !== undefined && (
              <div style={styles.row}>
                <span style={styles.label}>Size</span>
                <span style={styles.value}>{(checkpoint.size_bytes / 1024).toFixed(2)} KB</span>
              </div>
            )}
            {checkpoint.timestamp && (
              <div style={styles.row}>
                <span style={styles.label}>Timestamp</span>
                <span style={styles.value}>{new Date(checkpoint.timestamp * 1000).toLocaleString()}</span>
              </div>
            )}
            {checkpoint.arweave_tx_id && (
              <div style={styles.row}>
                <span style={styles.label}>Arweave Anchor</span>
                <span style={{ ...styles.value, fontSize: '12px' }} className="code-font">
                  {checkpoint.arweave_tx_id}
                </span>
              </div>
            )}
          </div>

          {checkpoint.signature && (
            <div style={styles.detailCard} className="glass-panel">
              <h3>Signatures</h3>
              {checkpoint.signer_pubkey && (
                <div style={styles.row}>
                  <span style={styles.label}>Signer Public Key</span>
                  <span className="code-font" style={{ ...styles.value, fontSize: '12px' }}>
                    {checkpoint.signer_pubkey}
                  </span>
                </div>
              )}
              <div>
                <span style={styles.label}>Signature</span>
                <div style={styles.sigBox} className="code-font">{checkpoint.signature}</div>
              </div>
            </div>
          )}
        </div>

        <div style={styles.rightCol}>
          {proofJson ? (
            <div style={styles.detailCard} className="glass-panel">
              <h3>SP1 Zero-Knowledge Proof</h3>
              <p style={{ color: 'var(--text-secondary)', fontSize: '13px', lineHeight: 1.5 }}>
                Cryptographic proof of deterministic correctness for this checkpoint.
              </p>
              <pre style={styles.codeBox} className="code-font">{proofJson}</pre>
              <Link href="/proofs/verify" className="glow-btn" style={{ textAlign: 'center', marginTop: '12px' }}>
                Verify this Proof
              </Link>
            </div>
          ) : (
            <div style={styles.detailCard} className="glass-panel">
              <h3>SP1 Proof</h3>
              <p style={{ color: 'var(--text-secondary)', fontSize: '13px' }}>
                No ZK proof attached to this checkpoint. Proof generation may still be in progress or this checkpoint uses ed25519 signing only.
              </p>
              <Link href="/proofs/verify" className="glow-btn" style={{ textAlign: 'center', marginTop: '12px' }}>
                Verify Proofs
              </Link>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

const styles: Record<string, React.CSSProperties> = {
  container: { display: 'flex', flexDirection: 'column', gap: '24px' },
  centerContainer: { display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', padding: '120px 24px', textAlign: 'center' },
  loader: { width: '40px', height: '40px', border: '3px solid rgba(255,255,255,0.05)', borderTopColor: 'var(--accent-blue)', borderRadius: '50%', animation: 'spin 1s linear infinite' },
  breadcrumb: { display: 'flex', alignItems: 'center', gap: '10px', fontSize: '14px', color: 'var(--text-secondary)' },
  errorBanner: { backgroundColor: 'rgba(239,68,68,0.08)', border: '1px solid rgba(239,68,68,0.4)', color: '#fca5a5', padding: '16px 20px', borderRadius: '10px', marginBottom: '20px', fontSize: '14px' },
  breadLink: { color: 'var(--text-secondary)' },
  breadCurrent: { color: 'var(--text-primary)', fontWeight: 600 },
  header: { display: 'flex', alignItems: 'center', gap: '16px' },
  title: { fontSize: '36px', fontWeight: 900, fontFamily: 'var(--font-display)' },
  statusBadge: { backgroundColor: 'rgba(16,185,129,0.12)', border: '1px solid rgba(16,185,129,0.25)', color: 'var(--accent-green)', fontSize: '13px', fontWeight: 700, padding: '4px 12px', borderRadius: '8px' },
  twoColumnLayout: { display: 'grid', gridTemplateColumns: '1.2fr 1fr', gap: '24px', alignItems: 'start' },
  leftCol: { display: 'flex', flexDirection: 'column', gap: '24px' },
  rightCol: { display: 'flex', flexDirection: 'column', gap: '24px' },
  detailCard: { padding: '24px', backgroundColor: 'var(--bg-card)', display: 'flex', flexDirection: 'column', gap: '14px' },
  row: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '10px', borderBottom: '1px solid rgba(255,255,255,0.02)', paddingBottom: '10px' },
  label: { fontSize: '13px', color: 'var(--text-secondary)', fontWeight: 500 },
  value: { fontSize: '14px', color: 'var(--text-primary)', fontWeight: 600 },
  sigBox: { backgroundColor: '#05070c', border: '1px solid rgba(255,255,255,0.05)', borderRadius: '8px', padding: '12px', fontSize: '11px', color: 'var(--text-secondary)', wordBreak: 'break-all', lineHeight: 1.4 },
  codeBox: { backgroundColor: '#05070c', border: '1px solid rgba(255,255,255,0.05)', borderRadius: '8px', padding: '16px', fontSize: '11px', color: '#cbd5e1', whiteSpace: 'pre-wrap', maxHeight: '400px', overflowY: 'auto' },
};
