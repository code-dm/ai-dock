import { UploadOutlined } from "@ant-design/icons";
import { Alert, App, Button, Flex, Image, Typography, Upload } from "antd";
import { useState, type ReactNode } from "react";
import { api, type UploadedImage } from "./api";

export function Page({
  title,
  extra,
  error,
  children,
}: {
  title: string;
  extra?: ReactNode;
  error?: string;
  children: ReactNode;
}) {
  return (
    <Flex vertical gap="middle">
      <Flex justify="space-between" align="center">
        <Typography.Title level={3} style={{ margin: 0 }}>
          {title}
        </Typography.Title>
        {extra}
      </Flex>
      {error && <Alert type="error" showIcon title={error} />}
      {children}
    </Flex>
  );
}

const MAX_SIZE = 1024 * 1024;
const TYPES = ["image/png", "image/jpeg", "image/webp"];

/** 二维码上传。可以放在 Form.Item 里使用，值是上传后的图片。真实类型由服务端检查。 */
export function ImageUpload({
  id,
  value,
  onChange,
}: {
  id?: string;
  value?: UploadedImage | null;
  onChange?: (v: UploadedImage | null) => void;
}) {
  const { message } = App.useApp();
  const [busy, setBusy] = useState(false);
  const upload = async (file: File) => {
    if (!TYPES.includes(file.type)) return void message.error("只支持 PNG、JPEG、WebP 图片");
    if (file.size > MAX_SIZE) return void message.error("图片不能超过 1 MB");
    setBusy(true);
    try {
      onChange?.(await api.uploadImage(file));
    } catch (e) {
      message.error((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Flex gap="small" align="center">
      {value && <Image src={value.url} alt="二维码" width={96} />}
      <Upload
        id={id}
        accept={TYPES.join(",")}
        showUploadList={false}
        beforeUpload={(file) => {
          void upload(file);
          return false;
        }}
      >
        <Button icon={<UploadOutlined />} loading={busy}>
          {value ? "换一张" : "上传图片"}
        </Button>
      </Upload>
      {value && (
        <Button type="text" danger onClick={() => onChange?.(null)}>
          移除图片
        </Button>
      )}
    </Flex>
  );
}
