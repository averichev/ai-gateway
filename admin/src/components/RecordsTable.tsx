import { SearchOutlined } from '@ant-design/icons'
import { Card, Dropdown, Input, Table, type MenuProps, type TableProps } from 'antd'
import { useState, type ComponentProps, type ReactNode } from 'react'
import type { ColumnType } from 'antd/es/table'

const collator = new Intl.Collator('ru', { numeric: true, sensitivity: 'base' })

export function field<T>(
  key: keyof T & string,
  title: string,
  display?: (row: T) => ReactNode,
): ColumnType<T> {
  return {
    key,
    title,
    sorter: (a, b) => collator.compare(String(a[key] ?? ''), String(b[key] ?? '')),
    render: (_, row) => (display ? display(row) : String(row[key] ?? '—')),
  }
}

interface RecordsProps<T> {
  rows?: T[]
  loading: boolean
  columns: TableProps<T>['columns']
  searchKeys: (keyof T)[]
  pageSizes?: number[]
  rowMenu?: (row: T) => MenuProps['items']
}

type MenuRowProps = ComponentProps<'tr'> & { menuItems?: MenuProps['items'] }
function MenuRow({ menuItems, ...props }: MenuRowProps) {
  return (
    <Dropdown menu={{ items: menuItems }} trigger={['contextMenu']}>
      <tr {...props} />
    </Dropdown>
  )
}

export function RecordsTable<T extends { id: string }>({
  rows = [],
  loading,
  columns,
  searchKeys,
  pageSizes = [10, 25, 50],
  rowMenu,
}: RecordsProps<T>) {
  const [search, setSearch] = useState('')
  const [page, setPage] = useState(1)
  const term = search.trim().toLocaleLowerCase('ru')
  const filtered = term
    ? rows.filter((row) =>
        searchKeys.some((key) =>
          String(row[key] ?? '')
            .toLocaleLowerCase('ru')
            .includes(term),
        ),
      )
    : rows
  return (
    <Card className="records-card">
      <Input
        prefix={<SearchOutlined aria-hidden="true" />}
        value={search}
        allowClear
        aria-label="Поиск"
        placeholder="Поиск…"
        className="table-search"
        onChange={(event) => {
          setSearch(event.target.value)
          setPage(1)
        }}
      />
      <Table<T>
        rowKey="id"
        size="middle"
        dataSource={filtered}
        columns={columns}
        loading={loading}
        components={rowMenu ? { body: { row: MenuRow } } : undefined}
        onRow={rowMenu ? (row): MenuRowProps => ({ menuItems: rowMenu(row) }) : undefined}
        scroll={{ x: 'max-content' }}
        pagination={{
          current: page,
          onChange: setPage,
          defaultPageSize: pageSizes[0],
          pageSizeOptions: pageSizes,
          showSizeChanger: true,
          showTotal: (total, [first, last]) => (total ? first + '–' + last + ' из ' + total : '0'),
        }}
      />
    </Card>
  )
}
