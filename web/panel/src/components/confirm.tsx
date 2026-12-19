import * as React from "react"
import { toast } from "sonner"

import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"

export type ConfirmOptions = {
  title: React.ReactNode
  description?: React.ReactNode
  /** 确认按钮文字，写成动作，如"删除用户"。 */
  confirmText?: string
  cancelText?: string
  /** 删除、重置这类改不回来的操作。 */
  destructive?: boolean
  /**
   * 确认后要做的事。给了它，对话框会等它完成：期间按钮显示进行中；
   * 出错时弹出错误、对话框保持打开，用户可以重试或取消。
   */
  onConfirm?: () => Promise<unknown> | unknown
}

type Pending = ConfirmOptions & { resolve: (ok: boolean) => void }

const ConfirmContext = React.createContext<((o: ConfirmOptions) => Promise<boolean>) | null>(null)

/** 打开确认框，返回用户是否确认（给了 onConfirm 时，返回它是否成功）。 */
export function useConfirm() {
  const confirm = React.useContext(ConfirmContext)
  if (!confirm) throw new Error("useConfirm 必须在 ConfirmProvider 里用")
  return confirm
}

export function ConfirmProvider({ children }: { children: React.ReactNode }) {
  const [pending, setPending] = React.useState<Pending | null>(null)
  const [open, setOpen] = React.useState(false)
  const [busy, setBusy] = React.useState(false)

  const confirm = React.useCallback(
    (o: ConfirmOptions) =>
      new Promise<boolean>((resolve) => {
        setPending({ ...o, resolve })
        setOpen(true)
      }),
    []
  )

  function finish(ok: boolean) {
    pending?.resolve(ok)
    setOpen(false)
  }

  async function onAction() {
    if (!pending?.onConfirm) return finish(true)
    setBusy(true)
    try {
      await pending.onConfirm()
      finish(true)
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <ConfirmContext.Provider value={confirm}>
      {children}
      <AlertDialog
        open={open}
        onOpenChange={(next) => {
          if (!next && !busy) finish(false)
        }}
        onOpenChangeComplete={(next) => {
          if (!next) setPending(null)
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{pending?.title}</AlertDialogTitle>
            {pending?.description ? <AlertDialogDescription>{pending.description}</AlertDialogDescription> : null}
          </AlertDialogHeader>
          <AlertDialogFooter>
            {/* 安全的选项先获得焦点：误按回车不会执行删除。 */}
            <AlertDialogCancel autoFocus disabled={busy}>
              {pending?.cancelText ?? "取消"}
            </AlertDialogCancel>
            <Button variant={pending?.destructive ? "destructive" : "default"} disabled={busy} onClick={onAction}>
              {busy ? <Spinner data-icon="inline-start" /> : null}
              {pending?.confirmText ?? "确定"}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </ConfirmContext.Provider>
  )
}
