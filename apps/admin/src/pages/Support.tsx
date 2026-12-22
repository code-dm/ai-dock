import { Button, Card, Form, Input, Skeleton } from "antd";
import { api, type Support, type SupportInput, type UploadedImage } from "../api";
import { useAction, useLoad } from "../hooks";
import { ImageUpload, Page } from "../ui";

type Values = Omit<SupportInput, "wechat_qr"> & { qr: UploadedImage | null };

const toValues = ({ wechat_qr, wechat_qr_url, ...rest }: Support): Values => ({
  ...rest,
  qr: wechat_qr && wechat_qr_url ? { id: wechat_qr, url: wechat_qr_url } : null,
});

export function SupportPage() {
  const { data, error } = useLoad(api.support);
  const { busy, run } = useAction();
  const save = ({ qr, ...rest }: Values) =>
    run(() => api.saveSupport({ ...rest, wechat_qr: qr?.id ?? null }), "已保存，客户端会在几分钟内更新");

  return (
    <Page title="客服信息" error={error}>
      <Card>
        {data ? (
          <Form layout="vertical" style={{ maxWidth: 480 }} initialValues={toValues(data)} onFinish={save}>
            <Form.Item name="wechat" label="客服微信号" extra="没有填写的项，客户端不会显示。">
              <Input maxLength={64} />
            </Form.Item>
            <Form.Item name="qr" label="微信二维码">
              <ImageUpload />
            </Form.Item>
            <Form.Item name="phone" label="客服电话">
              <Input maxLength={64} />
            </Form.Item>
            <Form.Item name="hours" label="工作时间">
              <Input maxLength={100} placeholder="例如：工作日 9:00-18:00" />
            </Form.Item>
            <Form.Item
              name="wecom_url"
              label="企业微信客服链接"
              rules={[{ pattern: /^\s*(https:\/\/.*)?$/, message: "必须以 https:// 开头" }]}
            >
              <Input maxLength={500} placeholder="https://work.weixin.qq.com/kfid/…" />
            </Form.Item>
            <Button type="primary" htmlType="submit" loading={busy}>
              保存
            </Button>
          </Form>
        ) : (
          <Skeleton active />
        )}
      </Card>
    </Page>
  );
}
