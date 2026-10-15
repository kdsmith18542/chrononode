'use client';

import { useState, useEffect } from 'react';
import { useRouter, useParams } from 'next/navigation';
import Link from 'next/link';
import { fetchChains, ChainInfo } from '../utils/api';

const CHAIN_ICONS: Record<string, string> = {
  'bitcoin-light': '₿',
  dogecoin: '🐕',
  baals: '🧬',
  bitcoin: '₿',
  ethereum: '♦',
  mock: '⚡',
};

export default function Navbar() {
  const router = useRouter();
  const params = useParams();
  
  const [selectedChain, setSelectedChain] = useState('bitcoin-light');
  const [searchQuery, setSearchQuery] = useState('');
  const [showDropdown, setShowDropdown] = useState(false);
  const [chains, setChains] = useState<ChainInfo[]>([]);

  // Load real chain list from API
  useEffect(() => {
    fetchChains().then(setChains).catch(() => {});
  }, []);

  // Sync chain with route parameter if available
  useEffect(() => {
    if (params?.chainId) {
      setSelectedChain(params.chainId as string);
    }
  }, [params?.chainId]);


  const handleSearch = (e: React.FormEvent) => {
    e.preventDefault();
    const query = searchQuery.trim();
    if (!query) return;

    // Direct routing logic
    if (/^\d+$/.test(query)) {
      // It's a block height
      router.push(`/blocks/${selectedChain}/${query}`);
    } else if (query.startsWith('0x') && query.length === 66) {
      // It's a transaction hash (EVM-like: 0x + 64 hex = 66 chars)
      router.push(`/tx/${selectedChain}/${query}`);
    } else if (query.length === 64) {
      // It's a raw sha256 transaction hash (Bitcoin-like)
      router.push(`/tx/${selectedChain}/${query}`);
    } else if (query.length === 66 && !query.startsWith('0x')) {
      // Raw transaction hash without 0x
      router.push(`/tx/${selectedChain}/${query}`);
    } else if (query.startsWith('0x') && query.length === 42) {
      // It's an EVM address (0x + 40 hex = 42 chars)
      router.push(`/address/${selectedChain}/${query}`);
    } else if (query.length >= 26 && query.length <= 35) {
      // Bitcoin-style address (usually 26-35 characters)
      router.push(`/address/${selectedChain}/${query}`);
    } else {
      // Fallback: search address
      router.push(`/address/${selectedChain}/${query}`);
    }
    setSearchQuery('');
  };


  return (
    <>
      <nav style={styles.nav} className="glass-panel">
        <div style={styles.navContent}>
          {/* Logo */}
          <Link href="/proofs" style={styles.logoContainer}>
            <div style={styles.logoIcon}>C</div>
            <span style={styles.logoText}>
              Chrono<span style={{color: 'var(--accent-blue)'}}>Node</span>
            </span>
            <span style={styles.logoBadge}>Alpha</span>
          </Link>

          {/* Nav Links */}
          <div style={styles.navLinks}>
            <Link href="/proofs/chains" style={styles.navLink}>Chains</Link>
            <Link href="/proofs/verify" style={styles.navLink}>Verify Proofs</Link>
            <Link href="/proofs/attestations" style={styles.navLink}>Attestations</Link>
            <a href="https://baals.network#explorer" target="_blank" rel="noopener noreferrer" style={styles.navLink}>BaaLS Explorer ↗</a>
          </div>

          {/* Chain Selector */}
          <div style={styles.dropdownContainer}>
            <button 
              onClick={() => setShowDropdown(!showDropdown)} 
              style={styles.dropdownBtn}
            >
              <span>{CHAIN_ICONS[selectedChain] || '⬡'}</span>
              <span>{chains.find(c => c.chain_id === selectedChain)?.display_name || selectedChain}</span>
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                <polyline points="6 9 12 15 18 9"></polyline>
              </svg>
            </button>
            {showDropdown && (
              <div style={styles.dropdownMenu} className="glass-panel">
                {chains.map((chain) => (
                  <button
                    key={chain.chain_id}
                    onClick={() => {
                      setSelectedChain(chain.chain_id);
                      setShowDropdown(false);
                      router.push(`/proofs?chain=${chain.chain_id}`);
                    }}
                    style={{
                      ...styles.dropdownItem,
                      backgroundColor: selectedChain === chain.chain_id ? 'rgba(59, 130, 246, 0.1)' : 'transparent',
                      color: selectedChain === chain.chain_id ? 'var(--text-primary)' : 'var(--text-secondary)'
                    }}
                  >
                    <span>{CHAIN_ICONS[chain.chain_id] || '⬡'}</span>
                    <span>{chain.display_name}</span>
                  </button>
                ))}
              </div>
            )}
          </div>

          {/* Search Bar */}
          <form onSubmit={handleSearch} style={styles.searchForm}>
            <div style={styles.searchContainer}>
              <input
                type="text"
                placeholder="Search Block Height, Tx Hash, Address..."
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                style={styles.searchInput}
              />
              <button type="submit" style={styles.searchSubmit}>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round">
                  <circle cx="11" cy="11" r="8"></circle>
                  <line x1="21" y1="21" x2="16.65" y2="16.65"></line>
                </svg>
              </button>
            </div>
          </form>

          {/* Link to Resurgence for staking/claims */}
          <div style={styles.actions}>
            <a
              href="https://resurge.baals.network"
              target="_blank"
              rel="noopener noreferrer"
              className="glow-btn"
              style={styles.connectBtn}
            >
              Resurgence ↗
            </a>
          </div>
        </div>
      </nav>

    </>
  );
}

const styles: Record<string, React.CSSProperties> = {
  nav: {
    position: 'sticky',
    top: 0,
    zIndex: 100,
    width: '100%',
    padding: '12px 24px',
    borderRadius: '0 0 var(--radius-md) var(--radius-md)',
    borderTop: 'none',
    borderLeft: 'none',
    borderRight: 'none',
    backgroundColor: 'rgba(9, 13, 22, 0.75)',
  },
  navContent: {
    maxWidth: '1400px',
    margin: '0 auto',
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: '20px',
  },
  logoContainer: {
    display: 'flex',
    alignItems: 'center',
    gap: '10px',
  },
  logoIcon: {
    width: '32px',
    height: '32px',
    background: 'var(--gradient-primary)',
    borderRadius: '8px',
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'center',
    fontWeight: 800,
    color: 'white',
    fontFamily: 'var(--font-display)',
    fontSize: '20px',
  },
  logoText: {
    fontFamily: 'var(--font-display)',
    fontSize: '20px',
    fontWeight: 800,
    letterSpacing: '-0.5px',
  },
  logoBadge: {
    backgroundColor: 'rgba(59, 130, 246, 0.12)',
    color: 'var(--accent-blue)',
    fontSize: '11px',
    fontWeight: 600,
    padding: '2px 8px',
    borderRadius: '20px',
    border: '1px solid rgba(59, 130, 246, 0.2)',
  },
  dropdownContainer: {
    position: 'relative',
  },
  dropdownBtn: {
    background: 'rgba(255, 255, 255, 0.04)',
    border: '1px solid var(--border-color)',
    color: 'var(--text-primary)',
    padding: '8px 14px',
    borderRadius: '10px',
    cursor: 'pointer',
    display: 'flex',
    alignItems: 'center',
    gap: '8px',
    fontSize: '14px',
    fontWeight: 500,
    transition: 'all 0.2s ease',
  },
  dropdownMenu: {
    position: 'absolute',
    top: 'calc(100% + 8px)',
    left: 0,
    width: '180px',
    padding: '6px',
    display: 'flex',
    flexDirection: 'column',
    gap: '4px',
    backgroundColor: '#0d111d',
    border: '1px solid var(--border-color)',
    borderRadius: '12px',
    boxShadow: '0 10px 25px rgba(0, 0, 0, 0.5)',
  },
  dropdownItem: {
    border: 'none',
    padding: '8px 12px',
    borderRadius: '8px',
    cursor: 'pointer',
    display: 'flex',
    alignItems: 'center',
    gap: '10px',
    fontSize: '14px',
    fontWeight: 500,
    textAlign: 'left',
    transition: 'all 0.15s ease',
  },
  searchForm: {
    flex: 1,
    maxWidth: '500px',
  },
  searchContainer: {
    position: 'relative',
    display: 'flex',
    alignItems: 'center',
  },
  searchInput: {
    width: '100%',
    backgroundColor: 'rgba(255, 255, 255, 0.03)',
    border: '1px solid var(--border-color)',
    color: 'var(--text-primary)',
    padding: '10px 16px',
    paddingRight: '40px',
    borderRadius: '12px',
    fontSize: '14px',
    outline: 'none',
    transition: 'all 0.25s ease',
  },
  searchSubmit: {
    position: 'absolute',
    right: '6px',
    background: 'transparent',
    border: 'none',
    color: 'var(--text-secondary)',
    cursor: 'pointer',
    padding: '6px',
    borderRadius: '8px',
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'center',
    transition: 'all 0.2s ease',
  },
  actions: {
    display: 'flex',
    alignItems: 'center',
    gap: '12px',
  },
  connectBtn: {
    padding: '8px 16px',
    fontSize: '14px',
    borderRadius: '10px',
  },
  navLinks: {
    display: 'flex',
    gap: '16px',
    alignItems: 'center',
  },
  navLink: {
    color: 'var(--text-secondary)',
    fontSize: '14px',
    fontWeight: 500,
    textDecoration: 'none',
    transition: 'color 0.2s ease',
  }
};
