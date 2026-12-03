import { Form, Modal, type FormInstance } from 'antd'
import { useId, type ReactNode } from 'react'
import { ApiError } from './Page'

interface FormDialogProps<T> {
  title: string
  form?: FormInstance<T>
  initialValues?: Partial<T>
  onSubmit: (values: T) => void
  onClose: () => void
  saving: boolean
  error: unknown
  disabled?: boolean
  okText?: string
  children: ReactNode
}

export function FormDialog<T>({
  title,
  form,
  initialValues,
  onSubmit,
  onClose,
  saving,
  error,
  disabled = false,
  okText = 'Сохранить',
  children,
}: FormDialogProps<T>) {
  const id = useId()
  return (
    <Modal
      open
      title={title}
      onCancel={onClose}
      okText={okText}
      cancelText="Отмена"
      confirmLoading={saving}
      closable={!saving}
      keyboard={!saving}
      mask={{ closable: !saving }}
      cancelButtonProps={{ disabled: saving }}
      okButtonProps={{ form: id, htmlType: 'submit', disabled }}
    >
      <Form<T>
        id={id}
        layout="vertical"
        form={form}
        initialValues={initialValues}
        disabled={saving}
        onFinish={(values) => {
          if (!saving && !disabled) onSubmit(values)
        }}
      >
        <ApiError error={error} fallback="Не удалось сохранить изменения" />
        {children}
      </Form>
    </Modal>
  )
}
