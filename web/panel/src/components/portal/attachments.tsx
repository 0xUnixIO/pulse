import * as React from "react"
import { ImagePlusIcon, XIcon } from "lucide-react"
import { toast } from "sonner"

import { Button } from "@/components/ui/button"

import type { PortalApi } from "./api"
import { errorText } from "./request"

/** 后端只收这几种（按扩展名和文件头判断），单张最大 5 MB，每个工单最多 20 张。 */
const ALLOWED_EXT = ["jpg", "jpeg", "png", "gif", "webp"]
const MAX_BYTES = 5 * 1024 * 1024
/** 一次最多附几张，免得一条消息太长。 */
const MAX_PER_MESSAGE = 6
const ACCEPT = ".jpg,.jpeg,.png,.gif,.webp,image/jpeg,image/png,image/gif,image/webp"

export type Picked = { key: string; file: File; url: string }

/** 待发送的图片：本地预览，发送时才上传。离开页面时释放预览地址。 */
export function usePickedImages() {
  const [files, setFiles] = React.useState<Picked[]>([])
  const ref = React.useRef(files)
  ref.current = files
  React.useEffect(() => () => ref.current.forEach((p) => URL.revokeObjectURL(p.url)), [])

  const add = React.useCallback((list: File[]) => {
    const rejected: string[] = []
    const ok: Picked[] = []
    for (const f of list) {
      const ext = f.name.split(".").pop()?.toLowerCase() ?? ""
      if (!ALLOWED_EXT.includes(ext)) rejected.push(`${f.name}（格式不支持）`)
      else if (f.size > MAX_BYTES) rejected.push(`${f.name}（超过 5 MB）`)
      else ok.push({ key: `${f.name}-${f.size}-${f.lastModified}-${Math.random()}`, file: f, url: URL.createObjectURL(f) })
    }
    const room = MAX_PER_MESSAGE - ref.current.length
    const kept = ok.slice(0, Math.max(0, room))
    ok.slice(kept.length).forEach((p) => URL.revokeObjectURL(p.url))
    if (ok.length > kept.length) rejected.push(`一次最多附 ${MAX_PER_MESSAGE} 张`)
    if (rejected.length) toast.error(`有图片没加上：${rejected.join("、")}`)
    if (kept.length) setFiles((prev) => [...prev, ...kept])
  }, [])

  const remove = React.useCallback((key: string) => {
    setFiles((prev) => {
      const p = prev.find((x) => x.key === key)
      if (p) URL.revokeObjectURL(p.url)
      return prev.filter((x) => x.key !== key)
    })
  }, [])

  const clear = React.useCallback(() => {
    setFiles((prev) => {
      prev.forEach((p) => URL.revokeObjectURL(p.url))
      return []
    })
  }, [])

  return { files, add, remove, clear }
}

/** 图片缩略图 + “添加图片”按钮；trailing 放在按钮同一行的右边（比如“发送”）。 */
export function Attachments({
  picked,
  disabled,
  trailing,
}: {
  picked: ReturnType<typeof usePickedImages>
  disabled?: boolean
  trailing?: React.ReactNode
}) {
  const inputRef = React.useRef<HTMLInputElement>(null)
  return (
    <div className="flex flex-col gap-2">
      {picked.files.length ? (
        <ul className="flex flex-wrap gap-2" aria-label="要发送的图片">
          {picked.files.map((p) => (
            <li key={p.key} className="relative">
              <img src={p.url} alt={p.file.name} className="size-16 rounded-md border object-cover" />
              <Button
                type="button"
                variant="secondary"
                size="icon-xs"
                className="absolute -top-2 -right-2 rounded-full border shadow-sm after:absolute after:-inset-2 pointer-coarse:size-7"
                aria-label={`移除 ${p.file.name}`}
                disabled={disabled}
                onClick={() => picked.remove(p.key)}
              >
                <XIcon />
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
      <div className="flex items-center justify-between gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="pointer-coarse:h-10"
          disabled={disabled}
          onClick={() => inputRef.current?.click()}
        >
          <ImagePlusIcon data-icon="inline-start" />
          添加图片
        </Button>
        <input
          ref={inputRef}
          type="file"
          accept={ACCEPT}
          multiple
          hidden
          onChange={(e) => {
            picked.add(Array.from(e.target.files ?? []))
            e.target.value = ""
          }}
        />
        {trailing}
      </div>
    </div>
  )
}

/** 依次上传图片，返回插进消息里的 Markdown 和失败的文件。 */
export async function uploadImages(api: PortalApi, ticketId: string, files: Picked[]) {
  const links: string[] = []
  const failed: string[] = []
  for (const p of files) {
    try {
      const img = await api.uploadImage(ticketId, p.file)
      const alt = img.filename.replace(/[[\]\\]/g, "")
      links.push(`![${alt}](/v1/uploads/tickets/${img.stored_name})`)
    } catch (e) {
      failed.push(`${p.file.name}：${errorText(e, "上传失败")}`)
    }
  }
  return { links, failed }
}
