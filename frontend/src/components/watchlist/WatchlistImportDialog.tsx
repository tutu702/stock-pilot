/**
 * Three-tab bulk import dialog: OCR screenshots / CSV upload / pasted codes,
 * all flowing into a unified candidate list. After the user picks the
 * target groups, calls `useWatchlistBatchAdd` to commit the additions.
 *
 * Multi-image candidates are merged by code via `mergeImportCandidates` —
 * already-matched rows win; `already_in_watchlist` is sticky (if any image
 * recognizes the code as already added, the merged row is flagged).
 */

import { useEffect, useMemo, useState } from 'react';

import {
  watchlistApi,
  type ImportCandidate,
  type ImportResult,
  type WatchlistGroup,
} from '../../api/watchlist';
import { useImportCodes, useWatchlistBatchAdd } from '../../lib/useSharedMutations';

export interface WatchlistImportDialogProps {
  open: boolean;
  groups: WatchlistGroup[];
  onClose: () => void;
  /** Success toast message; default text is auto-built. */
  onSuccess?: (msg: string) => void;
}

type Tab = 'image' | 'csv' | 'codes';

/** Merge multi-image candidate lists by code. */
function mergeImportCandidates(many: ImportCandidate[][]): ImportCandidate[] {
  const seen = new Map<string, ImportCandidate>();
  for (const list of many) {
    for (const c of list) {
      const prev = seen.get(c.code);
      if (!prev) {
        seen.set(c.code, { ...c });
      } else if (!prev.matched && c.matched) {
        // Keep the matched version
        seen.set(c.code, { ...c });
      } else if (prev.already_in_watchlist === false && c.already_in_watchlist === true) {
        // Sticky already_in_watchlist flag
        seen.set(c.code, { ...prev, already_in_watchlist: true });
      }
    }
  }
  return [...seen.values()].sort((a, b) => a.code.localeCompare(b.code));
}

export function WatchlistImportDialog({
  open,
  groups,
  onClose,
  onSuccess,
}: WatchlistImportDialogProps) {
  const [tab, setTab] = useState<Tab>('codes');
  const [text, setText] = useState('');
  const [csvFile, setCsvFile] = useState<File | null>(null);
  const [imageFiles, setImageFiles] = useState<File[]>([]);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [groupIds, setGroupIds] = useState<string[]>([]);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const importCodesM = useImportCodes();
  const batchAdd = useWatchlistBatchAdd();

  // Reset state each time the dialog opens
  useEffect(() => {
    if (open) {
      setResult(null);
      setError(null);
      setGroupIds([]);
    }
  }, [open]);

  // Candidate selection (defaults to checked: matched && !already_in_watchlist)
  const [selected, setSelected] = useState<Set<string>>(new Set());
  useEffect(() => {
    if (!result) return;
    const eligible = result.candidates
      .filter((c) => c.matched && !c.already_in_watchlist)
      .map((c) => c.code);
    setSelected(new Set(eligible));
  }, [result]);

  const eligibleCodes = useMemo(() => {
    if (!result) return [];
    return result.candidates
      .filter((c) => c.matched && !c.already_in_watchlist)
      .map((c) => c.code)
      .filter((code) => selected.has(code));
  }, [result, selected]);

  if (!open) return null;

  function toggleCode(code: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(code)) next.delete(code);
      else next.add(code);
      return next;
    });
  }

  async function parseCodes() {
    setError(null);
    try {
      const r = await importCodesM.mutateAsync(text);
      setResult(r);
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function parseCsv() {
    if (!csvFile) {
      setError('请选择 CSV/TXT 文件');
      return;
    }
    setError(null);
    try {
      const r = await watchlistApi.importCsv(csvFile);
      setResult(r);
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function parseImages() {
    if (imageFiles.length === 0) {
      setError('请选择 1-10 张截图');
      return;
    }
    setError(null);
    try {
      // Single image returns one candidates list; merge multi-image results by code.
      const lists = await Promise.all(
        imageFiles.map((f) => watchlistApi.importImage([f])),
      );
      const merged = mergeImportCandidates(lists.map((r) => r.candidates));
      setResult({
        provider: lists[0].provider,
        source: 'image',
        codes: merged.map((c) => c.code),
        candidates: merged,
      });
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function commit() {
    if (eligibleCodes.length === 0) return;
    setSubmitting(true);
    try {
      await batchAdd.mutateAsync({
        codes: eligibleCodes,
        group_ids: groupIds.length ? groupIds : undefined,
      });
      const newCount = eligibleCodes.length;
      const groupNames = groupIds
        .map((gid) => groups.find((g) => g.id === gid)?.name)
        .filter(Boolean)
        .join(', ');
      const msg = `已导入 ${newCount} 只${groupNames ? ` 到 ${groupNames}` : ''}`;
      onSuccess?.(msg);
      onClose();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal watchlist-import-modal"
        role="dialog"
        aria-label="批量导入"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="modal-header">
          <h3>批量导入</h3>
          <button type="button" onClick={onClose} aria-label="关闭">✕</button>
        </header>

        <div className="import-tabs" role="tablist">
          <button
            role="tab"
            aria-selected={tab === 'codes'}
            onClick={() => setTab('codes')}
            type="button"
          >
            粘贴代码
          </button>
          <button
            role="tab"
            aria-selected={tab === 'csv'}
            onClick={() => setTab('csv')}
            type="button"
          >
            CSV 文件
          </button>
          <button
            role="tab"
            aria-selected={tab === 'image'}
            onClick={() => setTab('image')}
            type="button"
          >
            截图 OCR
          </button>
        </div>

        {tab === 'codes' && (
          <div className="import-pane">
            <textarea
              placeholder="粘贴股票代码,空格/换行/逗号分隔 (如: 600519, 000001, 300750)"
              value={text}
              onChange={(e) => setText(e.target.value)}
              rows={5}
              data-testid="import-textarea"
            />
            <button
              type="button"
              onClick={parseCodes}
              disabled={!text.trim() || importCodesM.isPending}
              data-testid="import-parse"
            >
              {importCodesM.isPending ? '解析中…' : '解析'}
            </button>
          </div>
        )}

        {tab === 'csv' && (
          <div className="import-pane">
            <input
              type="file"
              accept=".csv,.txt,text/csv,text/plain"
              onChange={(e) => setCsvFile(e.target.files?.[0] ?? null)}
              data-testid="import-csv-file"
            />
            <button
              type="button"
              onClick={parseCsv}
              disabled={!csvFile}
              data-testid="import-csv-parse"
            >
              解析
            </button>
          </div>
        )}

        {tab === 'image' && (
          <div className="import-pane">
            <input
              type="file"
              accept="image/*"
              multiple
              onChange={(e) => {
                const list = Array.from(e.target.files ?? []).slice(0, 10);
                setImageFiles(list);
              }}
              data-testid="import-image-files"
            />
            <div className="muted">最多 10 张;已选 {imageFiles.length} 张</div>
            <button
              type="button"
              onClick={parseImages}
              disabled={imageFiles.length === 0}
              data-testid="import-image-parse"
            >
              解析
            </button>
          </div>
        )}

        {error && <div className="import-error">{error}</div>}

        {result && (
          <div className="import-result" data-testid="import-result">
            <div className="import-result-summary muted">
              provider=<code>{result.provider}</code>, source=<code>{result.source}</code>,{' '}
              识别 <strong>{result.candidates.filter((c) => c.matched).length}</strong>/
              {result.candidates.length}
            </div>
            <ul className="import-candidate-list">
              {result.candidates.map((c) => {
                const eligible = c.matched && !c.already_in_watchlist;
                return (
                  <li
                    key={c.code}
                    className={`import-candidate ${eligible ? 'eligible' : 'ineligible'}`}
                    data-testid={`import-candidate-${c.code}`}
                  >
                    <input
                      type="checkbox"
                      checked={selected.has(c.code)}
                      onChange={() => toggleCode(c.code)}
                      disabled={!eligible}
                      aria-label={`选择 ${c.code}`}
                    />
                    <span className="mono import-candidate-code">{c.code}</span>
                    <span className="import-candidate-name">
                      {c.name ?? <span className="muted">未识别</span>}
                    </span>
                    {c.asset_type && (
                      <span className="badge badge-asset-type">{c.asset_type}</span>
                    )}
                    {c.already_in_watchlist && (
                      <span className="badge badge-already">已在自选</span>
                    )}
                    {!c.matched && (
                      <span className="badge badge-unmatched">未匹配</span>
                    )}
                  </li>
                );
              })}
            </ul>

            <div className="import-target-groups">
              <label className="muted">目标分组(可多选)</label>
              <select
                multiple
                value={groupIds}
                onChange={(e) =>
                  setGroupIds(Array.from(e.target.selectedOptions).map((o) => o.value))
                }
                aria-label="目标分组"
                size={Math.min(6, Math.max(2, groups.length))}
                data-testid="import-target-groups"
              >
                {groups.map((g) => (
                  <option key={g.id} value={g.id}>
                    {g.color && '● '}
                    {g.name}
                  </option>
                ))}
              </select>
            </div>
          </div>
        )}

        <footer className="modal-footer">
          <button type="button" onClick={onClose}>取消</button>
          <button
            type="button"
            disabled={eligibleCodes.length === 0 || submitting}
            onClick={commit}
            data-testid="import-commit"
          >
            {submitting
              ? '导入中…'
              : `导入 ${eligibleCodes.length} 只${result?.source === 'image' ? ' (合并 ' + (imageFiles.length) + ' 图)' : ''}`}
          </button>
        </footer>
      </div>
    </div>
  );
}
