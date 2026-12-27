import { h } from 'vue'
import { dialog } from './ui.js'

/** 确认弹层：onClose / 点击按钮都显式销毁实例，避免按钮一直 loading 关不掉。 */
export function confirmDialog({ title, content, okText = '确定', okType = 'primary', cancelText = '取消' }) {
  return new Promise(resolve => {
    let inst
    let settled = false
    const finish = v => {
      if (settled) return
      settled = true
      resolve(v)
      if (inst) inst.destroy()
    }
    inst = dialog[okType === 'error' ? 'warning' : 'info']({
      title,
      content: () => h('div', { style: 'white-space:pre-line;line-height:1.65' }, content),
      positiveText: okText,
      negativeText: cancelText,
      positiveButtonProps: { type: okType === 'error' ? 'warning' : okType },
      onPositiveClick: () => { finish(true); return false },
      onNegativeClick: () => { finish(false); return false },
      onClose: () => { finish(false); return true },
      onAfterLeave: () => {
        if (inst) { inst.destroy(); inst = null }
      },
    })
  })
}
