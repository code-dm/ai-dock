import { Alert, Card, Col, Flex, Row, Segmented, Select, Statistic, Table } from "antd";
import { useState } from "react";
import { api, type Counts, type EventAction } from "../api";
import { useLoad } from "../hooks";
import { ACTIONS, PLATFORMS, errorLabel, formatTime, options, reminderText, successRate } from "../labels";
import { Page } from "../ui";

const COUNT_COLUMNS = [
  { title: "成功", dataIndex: "success" },
  { title: "失败", dataIndex: "failure" },
  { title: "取消", dataIndex: "cancelled" },
  { title: "成功率", key: "rate", render: (_: unknown, c: Counts) => successRate(c) },
];

export function OverviewPage() {
  const [days, setDays] = useState(30);
  const [action, setAction] = useState<EventAction>("install");
  const overview = useLoad(api.overview);
  const stats = useLoad(() => api.stats(days, action), `${days}-${action}`);
  const name = ACTIONS[action];
  const s = stats.data;

  return (
    <Page title="概览" error={overview.error ?? stats.error}>
      {overview.data?.reminders.map((r) => {
        const { level, text } = reminderText(r);
        return <Alert key={text} type={level} showIcon title={text} />;
      })}
      <Flex gap="small">
        <Segmented options={options(ACTIONS)} value={action} onChange={setAction} />
        <Select
          aria-label="时间范围"
          value={days}
          onChange={setDays}
          options={[7, 30, 90].map((d) => ({ value: d, label: `最近 ${d} 天` }))}
        />
      </Flex>
      <Row gutter={[16, 16]}>
        {[
          [`${name}成功`, s?.total.success],
          [`${name}失败`, s?.total.failure],
          ["用户取消", s?.total.cancelled],
          ["成功率", s && successRate(s.total)],
          [
            "清单有效期至",
            overview.data?.catalog ? formatTime(overview.data.catalog.expires_at) : "—",
          ],
        ].map(([title, value]) => (
          <Col key={title} xs={12} xl={title === "清单有效期至" ? 8 : 4}>
            <Card size="small">
              <Statistic title={title} value={value ?? "—"} />
            </Card>
          </Col>
        ))}
      </Row>
      <Row gutter={[16, 16]}>
        <Col xs={24} xl={12}>
          <Card size="small" title="各工具">
            <Table
              size="small"
              rowKey="tool_id"
              loading={stats.loading}
              dataSource={s?.tools}
              pagination={false}
              columns={[{ title: "工具", dataIndex: "tool_id" }, ...COUNT_COLUMNS]}
            />
          </Card>
        </Col>
        <Col xs={24} xl={12}>
          <Card size="small" title="失败原因（前 10）">
            <Table
              size="small"
              rowKey={(f) => `${f.tool_id}-${f.error_kind}-${f.platform}`}
              loading={stats.loading}
              dataSource={s?.failures}
              pagination={false}
              columns={[
                { title: "原因", dataIndex: "error_kind", render: errorLabel },
                { title: "工具", dataIndex: "tool_id" },
                { title: "平台", dataIndex: "platform", render: (p: keyof typeof PLATFORMS) => PLATFORMS[p] },
                { title: "次数", dataIndex: "count" },
              ]}
            />
          </Card>
        </Col>
        <Col span={24}>
          <Card size="small" title="每天">
            <Table
              size="small"
              rowKey="day"
              loading={stats.loading}
              dataSource={s?.daily.toReversed()}
              pagination={{ pageSize: 10, hideOnSinglePage: true }}
              columns={[{ title: "日期", dataIndex: "day" }, ...COUNT_COLUMNS]}
            />
          </Card>
        </Col>
      </Row>
    </Page>
  );
}
