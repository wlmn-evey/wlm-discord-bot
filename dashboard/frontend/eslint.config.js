import js from '@eslint/js'
import globals from 'globals'
import reactHooks from 'eslint-plugin-react-hooks'
import reactRefresh from 'eslint-plugin-react-refresh'

// Mark JSX tag identifiers (including `<motion.div>` member expressions) as used
// so `no-unused-vars` catches dead PascalCase component imports and UPPER_SNAKE_CASE
// constants without needing the overly broad `^[A-Z_]` ignore wildcard.
const jsxUsesVarsPlugin = {
  rules: {
    'jsx-uses-vars': {
      meta: { type: 'problem', schema: [] },
      create(context) {
        const sourceCode = context.sourceCode
        return {
          JSXOpeningElement(node) {
            let target = node.name
            while (target && target.type === 'JSXMemberExpression') {
              target = target.object
            }
            if (target && target.type === 'JSXIdentifier') {
              sourceCode.markVariableAsUsed(target.name, node)
            }
          },
        }
      },
    },
  },
}

export default [
  { ignores: ['dist'] },
  {
    files: ['**/*.{js,jsx}'],
    languageOptions: {
      ecmaVersion: 2020,
      globals: globals.browser,
      parserOptions: {
        ecmaVersion: 'latest',
        ecmaFeatures: { jsx: true },
        sourceType: 'module',
      },
    },
    plugins: {
      'react-hooks': reactHooks,
      'react-refresh': reactRefresh,
      'wlm-jsx': jsxUsesVarsPlugin,
    },
    rules: {
      ...js.configs.recommended.rules,
      ...reactHooks.configs.recommended.rules,
      'wlm-jsx/jsx-uses-vars': 'error',
      'no-unused-vars': [
        'error',
        {
          varsIgnorePattern: '^_|^React$',
          argsIgnorePattern: '^_',
          caughtErrorsIgnorePattern: '^_',
        },
      ],
      'react-refresh/only-export-components': [
        'warn',
        { allowConstantExport: true },
      ],
    },
  },
  {
    files: ['src/**/*.test.{js,jsx}', 'src/test/**/*.{js,jsx}'],
    languageOptions: {
      globals: {
        ...globals.browser,
        ...globals.node,
      },
    },
    rules: {
      'react-refresh/only-export-components': 'off',
    },
  },
]
