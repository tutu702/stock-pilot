/**
 * The signal library dialog (方案 §7.1 / §11.1).
 *
 * The signal is a **system-level asset**: its definition is a Polars
 * expression text (方案 §6.4) that the Rust side compiles and evaluates
 * into a csg_* column. A strategy only **references** a signal id
 * (ENTRY_SIGNALS / EXIT_SIGNALS) — it never implements the logic itself.
 *
 * ★ The field chips and the operator list come from
 *   `GET /signals/options` — the single source of truth shared with the
 *   AI prompt. A second list here would drift, and a drifted list produces
 *   expressions the gate refuses.
 *
 * ★ The dialog never rewrites the user's code: inserting a signal id puts
 *   the quoted id at the **cursor** of the carrier — the user decides where
 *   it lands.
 */

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useMemo, useState } from 'react';

import {
  SignalEntry,
  SignalExpressionError,
  SignalKind,
  signalApi,
} from '../../api/signals';

import styles from './SignalLibraryDialog.module.css';

export interface SignalLibraryDialogProps {
  onClose: () => void;
  /** Insert a signal id into the carrier at the cursor. */
  onInsert?: (id: string) => void;
}

interface FormState {
  id: string;
  name: string;
  kind: SignalKind;
  enabled: boolean;
  expression: string;
}

const EMPTY_FORM: FormState = {
  id: '',
  name: '',
  kind: 'both',
  enabled: true,
  expression: '',
};

/** The id rule of the backend — `^[a-z][a-z0-9_]{1,40}$`. */
function validId(id: string): boolean {
  return /^[a-z][a-z0-9_]{1,40}$/.test(id);
}

export default function SignalLibraryDialog({
  onClose,
  onInsert,
}: SignalLibraryDialogProps) {
  const queryClient = useQueryClient();
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [editing, setEditing] = useState<string | null>(null);
  const [errors, setErrors] = useState<SignalExpressionError[]>([]);
  const [message, setMessage] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  const list = useQuery({
    queryKey: ['signals'],
    queryFn: () => signalApi.list(),
  });
  const options = useQuery({
    queryKey: ['signal-options'],
    queryFn: () => signalApi.options(),
  });

  const signals = useMemo(() => list.data?.signals ?? [], [list.data]);
  const builtin = signals.filter((s) => s.source === 'builtin');
  const custom = signals.filter((s) => s.source !== 'builtin');

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ['signals'] });
  };

  const validate = useMutation({
    mutationFn: (expression: string) => signalApi.validate(expression),
    onSuccess: (result) => {
      setErrors(result.errors);
      setFailure(result.ok ? null : '表达式不合法');
    },
    onError: (err: unknown) => setFailure(String(err)),
  });

  const save = useMutation({
    mutationFn: (input: { id: string; body: FormState }) =>
      editing
        ? signalApi.update(input.id, {
            name: input.body.name,
            kind: input.body.kind,
            enabled: input.body.enabled,
            expression: input.body.expression,
          })
        : signalApi.create({
            id: input.body.id,
            name: input.body.name,
            kind: input.body.kind,
            enabled: input.body.enabled,
            expression: input.body.expression,
          }),
    onSuccess: () => {
      setMessage('已保存');
      setFailure(null);
      setEditing(null);
      setForm(EMPTY_FORM);
      setErrors([]);
      refresh();
    },
    onError: (err: unknown) => {
      setMessage(null);
      setFailure(String(err));
    },
  });

  const remove = useMutation({
    mutationFn: (id: string) => signalApi.remove(id),
    onSuccess: () => {
      setMessage('已删除');
      setFailure(null);
      refresh();
    },
    onError: (err: unknown) => setFailure(String(err)),
  });

  const archive = useMutation({
    mutationFn: (input: { id: string; archived: boolean }) =>
      input.archived
        ? signalApi.archive(input.id)
        : signalApi.unarchive(input.id),
    onSuccess: () => {
      setMessage('已更新归档状态');
      setFailure(null);
      refresh();
    },
    onError: (err: unknown) => setFailure(String(err)),
  });

  const startEdit = (signal: SignalEntry) => {
    setEditing(signal.id);
    setForm({
      id: signal.id,
      name: signal.name,
      kind: signal.kind,
      enabled: signal.enabled,
      expression: signal.expression,
    });
    setErrors([]);
    setMessage(null);
    setFailure(null);
  };

  const startCreate = () => {
    setEditing(null);
    setForm(EMPTY_FORM);
    setErrors([]);
    setMessage(null);
    setFailure(null);
  };

  const submit = () => {
    const id = (editing ?? form.id).trim();
    if (!validId(id)) {
      setFailure('信号 id 必须是小写字母开头，只含小写字母、数字和下划线');
      return;
    }
    if (form.name.trim() === '') {
      setFailure('显示名不能为空');
      return;
    }
    save.mutate({ id, body: { ...form, id } });
  };

  const insertField = (fieldId: string) => {
    setForm((prev) => ({
      ...prev,
      expression:
        prev.expression.trim() === ''
          ? fieldId
          : prev.expression.replace(/\s*$/, ' ') + fieldId,
    }));
  };

  const renderRow = (signal: SignalEntry) => (
    <div key={signal.id} className={styles.row}>
      <div className={styles.rowMain}>
        <span className={styles.rowName}>{signal.name}</span>
        <code className={styles.rowId}>{signal.id}</code>
        <span className={styles.rowKind}>
          {signal.kind === 'entry'
            ? '入场'
            : signal.kind === 'exit'
              ? '出场'
              : '入场与出场'}
        </span>
        {signal.source === 'builtin' && (
          <span className={styles.rowBadge}>内置</span>
        )}
        {signal.archived && <span className={styles.rowBadge}>已归档</span>}
        {!signal.enabled && <span className={styles.rowBadge}>已停用</span>}
        <code className={styles.rowExpr}>{signal.expression}</code>
      </div>
      <div className={styles.rowActions}>
        {onInsert && (
          <button
            type="button"
            className={styles.secondary}
            onClick={() => onInsert(signal.id)}
            title="把信号 id 插入到策略代码的光标处"
          >
            插入
          </button>
        )}
        {signal.source !== 'builtin' && (
          <>
            <button type="button" className={styles.secondary} onClick={() => startEdit(signal)}>
              编辑
            </button>
            <button
              type="button"
              className={styles.secondary}
              onClick={() => archive.mutate({ id: signal.id, archived: !signal.archived })}
            >
              {signal.archived ? '取消归档' : '归档'}
            </button>
            <button
              type="button"
              className={styles.danger}
              onClick={() => remove.mutate(signal.id)}
            >
              删除
            </button>
          </>
        )}
      </div>
    </div>
  );

  return (
    <div className={styles.overlay} role="dialog" aria-label="信号库">
      <div className={styles.panel}>
        <header className={styles.header}>
          <h3 className={styles.title}>信号库</h3>
          <button type="button" className={styles.secondary} onClick={onClose}>
            关闭
          </button>
        </header>

        <p className={styles.hint}>
          信号是系统级资产：定义是一段 Polars 表达式，由后端编译并在面板上求值成
          csg_* 列。策略用 ENTRY_SIGNALS / EXIT_SIGNALS 引用信号 id —— 入场取
          「全部命中」，出场取「任一命中」。
        </p>

        <section className={styles.block}>
          <div className={styles.blockHead}>
            <h4 className={styles.blockTitle}>内置信号</h4>
          </div>
          {builtin.length === 0 ? (
            <p className={styles.muted}>没有内置信号。</p>
          ) : (
            builtin.map(renderRow)
          )}
        </section>

        <section className={styles.block}>
          <div className={styles.blockHead}>
            <h4 className={styles.blockTitle}>我的信号</h4>
            <button type="button" className={styles.primary} onClick={startCreate}>
              新建
            </button>
          </div>
          {custom.length === 0 ? (
            <p className={styles.muted}>还没有自己的信号。</p>
          ) : (
            custom.map(renderRow)
          )}
        </section>

        <section className={styles.block}>
          <h4 className={styles.blockTitle}>
            {editing ? '编辑信号 · ' + editing : '新建信号'}
          </h4>
          <div className={styles.form}>
            <label className={styles.field}>
              <span>id</span>
              <input
                value={form.id}
                disabled={editing !== null}
                placeholder="ma_breakout"
                onChange={(e) => setForm((p) => ({ ...p, id: e.target.value }))}
                data-testid="signal-id"
              />
            </label>
            <label className={styles.field}>
              <span>显示名</span>
              <input
                value={form.name}
                placeholder="站上 20 日均线"
                onChange={(e) => setForm((p) => ({ ...p, name: e.target.value }))}
                data-testid="signal-name"
              />
            </label>
            <label className={styles.field}>
              <span>用途</span>
              <select
                value={form.kind}
                onChange={(e) =>
                  setForm((p) => ({ ...p, kind: e.target.value as SignalKind }))
                }
                data-testid="signal-kind"
              >
                {(options.data?.kinds ?? [
                  { value: 'entry', label: '入场' },
                  { value: 'exit', label: '出场' },
                  { value: 'both', label: '入场与出场' },
                ]).map((kind) => (
                  <option key={kind.value} value={kind.value}>
                    {kind.label}
                  </option>
                ))}
              </select>
            </label>
            <label className={styles.field}>
              <span>启用</span>
              <input
                type="checkbox"
                checked={form.enabled}
                onChange={(e) => setForm((p) => ({ ...p, enabled: e.target.checked }))}
              />
            </label>
            <label className={styles.fieldWide}>
              <span>表达式</span>
              <textarea
                value={form.expression}
                rows={3}
                spellCheck={false}
                placeholder="close &gt; ma20"
                onChange={(e) => setForm((p) => ({ ...p, expression: e.target.value }))}
                data-testid="signal-expression"
              />
            </label>
          </div>

          {options.data && (
            <div className={styles.chipsBlock}>
              {options.data.groups.map((group) => (
                <div key={group.key} className={styles.chipGroup}>
                  <span className={styles.chipGroupLabel}>{group.label}</span>
                  <div className={styles.chips}>
                    {options.data!.fields
                      .filter((f) => f.group === group.key)
                      .map((field) => (
                        <button
                          key={field.id}
                          type="button"
                          className={styles.chip}
                          onClick={() => insertField(field.id)}
                          title={field.label}
                        >
                          {field.id}
                        </button>
                      ))}
                  </div>
                </div>
              ))}
            </div>
          )}

          {errors.length > 0 && (
            <ul className={styles.errors} data-testid="signal-errors">
              {errors.map((err, index) => (
                <li key={index}>
                  <code>{err.code}</code> {err.message}（位置 {err.position}）
                </li>
              ))}
            </ul>
          )}
          {failure && <p className={styles.error}>{failure}</p>}
          {message && <p className={styles.ok}>{message}</p>}

          <div className={styles.actions}>
            <button
              type="button"
              className={styles.secondary}
              onClick={() => validate.mutate(form.expression)}
              disabled={validate.isPending}
            >
              校验表达式
            </button>
            <button
              type="button"
              className={styles.primary}
              onClick={submit}
              disabled={save.isPending}
              data-testid="signal-save"
            >
              {save.isPending ? '保存中…' : '保存信号'}
            </button>
          </div>
        </section>
      </div>
    </div>
  );
}
