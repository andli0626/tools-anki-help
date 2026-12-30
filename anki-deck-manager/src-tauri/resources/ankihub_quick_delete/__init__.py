# AnkiHub 一键删卡（配套 Anki 插件）
#
# 处理笔记样式注入到卡片答案末尾的「删除此卡」按钮：
#   <button type="button" class="ah-del-card" onclick="pycmd('ankihub:delete-current-card')">删除此卡</button>
# 点击后弹出确认框，仅删除当前这一张卡片（保留笔记与其他卡片），
# 使用 Anki 的 remove_cards_and_orphaned_notes，可通过 Anki 撤销（⌘Z / Ctrl+Z）恢复。

from aqt import gui_hooks, mw
from aqt.operations import CollectionOp
from aqt.qt import QMessageBox

BRIDGE_CMD = "ankihub:delete-current-card"


def _handle_delete(context):
    if mw is None or mw.col is None:
        return
    from aqt.utils import tooltip

    card = getattr(context, "card", None)
    if card is None and getattr(mw, "reviewer", None) is not None:
        card = mw.reviewer.card
    if card is None:
        tooltip("当前没有可删除的卡片")
        return
    card_id = int(card.id)

    ret = QMessageBox.question(
        mw,
        "删除当前卡片",
        "确定删除当前这张卡片吗？\n\n"
        "• 只删除当前卡片，同一笔记的其他卡片会保留\n"
        "• 笔记没有其他卡片时会一并清理\n"
        "• 删除后可用 撤销（⌘Z / Ctrl+Z）恢复",
        QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
        QMessageBox.StandardButton.No,
    )
    if ret != QMessageBox.StandardButton.Yes:
        return

    def op(col):
        return col.remove_cards_and_orphaned_notes([card_id])

    def on_success(_changes):
        reviewer = getattr(mw, "reviewer", None)
        if reviewer is not None and getattr(reviewer, "card", None) is not None:
            if int(reviewer.card.id) == card_id:
                try:
                    reviewer.nextCard()
                except Exception:
                    pass
        tooltip("已删除当前卡片（可撤销）")

    def on_failure(exc):
        tooltip("删除卡片失败：%s" % exc)

    CollectionOp(parent=mw, op=op).success(on_success).failure(on_failure).run_in_background()


def _on_js_message(handled, message, context):
    if message == BRIDGE_CMD:
        try:
            _handle_delete(context)
        except Exception as exc:  # 兜底：不让插件异常打断复习界面
            try:
                from aqt.utils import tooltip

                tooltip("一键删卡出错：%s" % exc)
            except Exception:
                pass
        return (True, None)
    return handled


def _register_hook():
    # gui_hooks 的钩子对象不可迭代，用挂在 gui_hooks 上的标记避免重复注册
    if getattr(gui_hooks, "_ankihub_quick_delete_registered", False):
        return
    gui_hooks.webview_did_receive_js_message.append(_on_js_message)
    try:
        gui_hooks._ankihub_quick_delete_registered = True
    except Exception:
        pass


_register_hook()