import * as React from "react"
import { EyeIcon, EyeOffIcon, KeyRoundIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldError, FieldLabel } from "@/components/ui/field"
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "@/components/ui/input-group"

/** 后端打码值（如 sk_live_****abcd、abcd****wxyz）的末尾几位；太短被整个遮住时返回 null。 */
export function maskedTail(masked: string): string | null {
  const m = /\*([^*]{1,4})$/.exec(masked)
  return m?.[1] ?? null
}

/**
 * 密钥输入：已保存的只显示"已设置（尾号 xxxx）"，点"更换"才出现输入框，
 * 不回显完整值。没保存过时直接是输入框。输入默认遮住，可点眼睛显示。
 */
export function SecretField({
  id,
  label,
  required,
  masked,
  value,
  onChange,
  editing,
  onEditingChange,
  placeholder,
  description,
  error,
  onRemove,
}: {
  id: string
  label: string
  required?: boolean
  /** 后端给的打码值，空串表示没设置。 */
  masked: string
  value: string
  onChange: (v: string) => void
  editing: boolean
  onEditingChange: (editing: boolean) => void
  placeholder?: string
  description?: React.ReactNode
  error?: string | null
  /** 给了就在已设置时多一个"移除"按钮（后端允许清空时才给）。 */
  onRemove?: () => void
}) {
  const [show, setShow] = React.useState(false)
  const inputRef = React.useRef<HTMLInputElement>(null)
  const isSet = masked !== ""
  const tail = maskedTail(masked)
  const errorId = `${id}-error`

  React.useEffect(() => {
    if (editing && isSet) inputRef.current?.focus()
  }, [editing, isSet])

  return (
    <Field data-invalid={!!error || undefined}>
      <FieldLabel htmlFor={isSet && !editing ? undefined : id}>
        {label}
        {required && !isSet ? (
          <span className="text-destructive" aria-hidden>
            *
          </span>
        ) : null}
      </FieldLabel>
      {isSet && !editing ? (
        <div className="flex flex-wrap items-center gap-2">
          <div className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg border bg-muted/50 px-2.5 text-sm">
            <KeyRoundIcon aria-hidden className="size-4 shrink-0 text-muted-foreground" />
            <span className="truncate">
              已设置
              {tail ? (
                <span className="text-muted-foreground">
                  （尾号 <span className="font-mono">{tail}</span>）
                </span>
              ) : null}
            </span>
          </div>
          <Button type="button" variant="outline" aria-label={`更换${label}`} onClick={() => onEditingChange(true)}>
            更换
          </Button>
          {onRemove ? (
            <Button type="button" variant="ghost" aria-label={`移除${label}`} onClick={onRemove}>
              移除
            </Button>
          ) : null}
        </div>
      ) : (
        <div className="flex items-center gap-2">
          <InputGroup>
            <InputGroupInput
              ref={inputRef}
              id={id}
              type={show ? "text" : "password"}
              required={required && !isSet}
              autoComplete="new-password"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              className="font-mono"
              placeholder={placeholder}
              value={value}
              aria-invalid={!!error || undefined}
              aria-describedby={error ? errorId : undefined}
              onChange={(e) => onChange(e.target.value)}
            />
            <InputGroupAddon align="inline-end">
              <InputGroupButton
                size="icon-xs"
                aria-label={show ? `隐藏${label}` : `显示${label}`}
                aria-pressed={show}
                onClick={() => setShow((s) => !s)}
              >
                {show ? <EyeOffIcon /> : <EyeIcon />}
              </InputGroupButton>
            </InputGroupAddon>
          </InputGroup>
          {isSet ? (
            <Button
              type="button"
              variant="ghost"
              onClick={() => {
                onChange("")
                onEditingChange(false)
              }}
            >
              取消
            </Button>
          ) : null}
        </div>
      )}
      {description ? <FieldDescription>{description}</FieldDescription> : null}
      {error ? <FieldError id={errorId}>{error}</FieldError> : null}
    </Field>
  )
}
