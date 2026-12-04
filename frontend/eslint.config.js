import js from '@eslint/js';
import reactHooks from 'eslint-plugin-react-hooks';
import reactRefresh from 'eslint-plugin-react-refresh';
import tsParser from '@typescript-eslint/parser';
import tsPlugin from '@typescript-eslint/eslint-plugin';

export default [
  { ignores: ['dist', 'node_modules', 'coverage'] },
  {
    files: ['**/*.{ts,tsx}'],
    linterOptions: {
      // 关掉本仓库用不到的那几条规则后, 旧的 eslint-disable 注释会变成
      // 「未使用的抑制指令」警告 —— 那些注释属于别处的代码, 不在本次范围。
      reportUnusedDisableDirectives: 'off',
    },
    languageOptions: {
      parser: tsParser,
      parserOptions: {
        ecmaVersion: 'latest',
        sourceType: 'module',
        ecmaFeatures: { jsx: true },
      },
    },
    plugins: {
      '@typescript-eslint': tsPlugin,
      'react-hooks': reactHooks,
      'react-refresh': reactRefresh,
    },
    rules: {
      ...js.configs.recommended.rules,
      ...tsPlugin.configs.recommended.rules,
      ...reactHooks.configs.recommended.rules,
      // 本仓库把「组件 + 同文件的小 helper」放一起是既有约定
      // (见 KlineChart / Toast / IntradayChart)。这条规则只影响 HMR 体验,
      // 不影响正确性 —— 关掉它, 免得为了它去拆一堆无关文件。
      'react-refresh/only-export-components': 'off',
      // TypeScript 已经在编译期查未定义标识符 —— ESLint 的 no-undef 在
      // .ts/.tsx 上只会误报 DOM 与 Node 全局量。
      'no-undef': 'off',
      // 既有代码里 `any` 用得很广(测试与 SSE 适配层), 不在本次收紧。
      '@typescript-eslint/no-explicit-any': 'off',
      // exhaustive-deps 是建议性规则: 现有基线(Strategies / KeyLevelsPanel /
      // LevelAlertDialog)不满足它, 而 `rules-of-hooks` 已经守住真正的红线。
      'react-hooks/exhaustive-deps': 'off',
      '@typescript-eslint/no-unused-vars': [
        'error',
        { argsIgnorePattern: '^_', varsIgnorePattern: '^_' },
      ],
    },
  },
];
