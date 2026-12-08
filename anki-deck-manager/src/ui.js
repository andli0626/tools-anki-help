import { createDiscreteApi } from 'naive-ui'

export const { message, dialog } = createDiscreteApi(['message', 'dialog'], {
  configProviderProps: {
    themeOverrides: {
      common: {
        primaryColor: '#0a84ff',
        primaryColorHover: '#0a84ff',
        primaryColorPressed: '#0060df',
        borderRadius: '8px',
      },
    },
  },
})
