export const requiredText = [{ required: true, whitespace: true, message: 'Заполните поле' }]
export const emailRules = [
  ...requiredText,
  { type: 'email' as const, message: 'Введите адрес электронной почты' },
]

interface Choice {
  label: string
  value: string
}

export function searchChoices(options: Choice[]) {
  // A selected value should open the full list. Only free text narrows the choices.
  const values = new Set(options.map((option) => option.value))
  return {
    filterOption: (text: string, option?: Choice) =>
      values.has(text) || Boolean(option?.label.toLowerCase().includes(text.toLowerCase())),
  }
}
