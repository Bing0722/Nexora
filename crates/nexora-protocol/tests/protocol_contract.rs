use nexora_protocol::{
    ActivateParams, CallChain, CodecError, Direction, ErrorCode, FrameDecoder, IdGenerator,
    InFlightTable, IncomingFrameClass, InitializeParams, InitializeResult, MAX_FRAME_BYTES,
    METHOD_PLUGIN_ACTIVATE, METHOD_PLUGIN_INITIALIZE, METHOD_SERVICE_INVOKE, METHOD_VIEW_RENDER,
    Message, PROTOCOL_VERSION, ProtocolVersion, RequestId, ResponseId, ResponseOutcome,
    ServiceInvokeParams, UI_SCHEMA_VERSION, ViewRenderParams, decode_line, decode_line_classified,
    encode_frame, matches_version_req,
};
use serde_json::json;

const FIXTURE: &str = include_str!("fixtures/open_packages_page.jsonl");

#[test]
fn canonical_fixture_decodes_in_whole_crlf_and_byte_chunks() {
    let expected = decode_all_messages(FIXTURE.as_bytes());
    assert_eq!(expected.len(), 10);

    // CRLF 换行兼容测试。
    let crlf = FIXTURE.replace('\n', "\r\n");
    assert_eq!(decode_all_messages(crlf.as_bytes()), expected);

    // 逐字节拆帧测试。
    let mut byte_decoder = FrameDecoder::new();
    let mut byte_messages = Vec::new();
    for b in FIXTURE.as_bytes() {
        for line in byte_decoder.push(std::slice::from_ref(b)).unwrap() {
            byte_messages.push(decode_line(&line).unwrap());
        }
    }
    assert!(!byte_decoder.has_buffered_data());
    assert_eq!(byte_messages, expected);

    // 核对关键消息可往返编码并解析为强类型载荷。
    for msg in &expected {
        let encoded = encode_frame(msg).unwrap();
        let mut single = FrameDecoder::new();
        let lines = single.push(&encoded).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(&decode_line(&lines[0]).unwrap(), msg);
    }

    match &expected[0] {
        Message::Request(req) => {
            assert_eq!(req.id.direction(), Some(Direction::Host));
            assert_eq!(req.method, METHOD_PLUGIN_INITIALIZE);
            let params: InitializeParams = serde_json::from_value(req.params.clone()).unwrap();
            assert_eq!(params.protocol, PROTOCOL_VERSION);
            assert_eq!(params.ui_schema, UI_SCHEMA_VERSION);
            assert_eq!(params.session, "s7");
        }
        other => panic!("expected initialize request, got {other:?}"),
    }

    match &expected[1] {
        Message::Response(resp) => {
            assert_eq!(resp.id, ResponseId::Id(RequestId::new("h-1").unwrap()));
            let ResponseOutcome::Result(val) = &resp.outcome else {
                panic!("expected result");
            };
            let res: InitializeResult = serde_json::from_value(val.clone()).unwrap();
            assert_eq!(res.plugin_id, "nexora.package-manager");
            assert_eq!(res.protocol, PROTOCOL_VERSION);
        }
        other => panic!("expected initialize response, got {other:?}"),
    }

    match &expected[2] {
        Message::Request(req) => {
            assert_eq!(req.method, METHOD_PLUGIN_ACTIVATE);
            let params: ActivateParams = serde_json::from_value(req.params.clone()).unwrap();
            assert_eq!(params.reason, "onView:packages");
        }
        other => panic!("expected activate request, got {other:?}"),
    }

    match &expected[4] {
        Message::Request(req) => {
            assert_eq!(req.method, METHOD_VIEW_RENDER);
            let params: ViewRenderParams = serde_json::from_value(req.params.clone()).unwrap();
            assert_eq!(params.view, "packages");
        }
        other => panic!("expected view.render request, got {other:?}"),
    }

    match &expected[7] {
        Message::Request(req) => {
            assert_eq!(req.id.direction(), Some(Direction::Plugin));
            assert_eq!(req.method, METHOD_SERVICE_INVOKE);
            let params: ServiceInvokeParams = serde_json::from_value(req.params.clone()).unwrap();
            assert_eq!(params.service, "runtime.node.list");
            assert!(matches_version_req("1.2.3", &params.requires).unwrap());
        }
        other => panic!("expected plugin reverse service.invoke, got {other:?}"),
    }

    match &expected[8] {
        Message::Response(resp) => {
            let ResponseOutcome::Error(err) = &resp.outcome else {
                panic!("expected error");
            };
            assert_eq!(err.error_code(), ErrorCode::ServiceUnavailable);
            assert_eq!(
                err.data.as_ref().and_then(|d| d.service.as_deref()),
                Some("runtime.node.list")
            );
        }
        other => panic!("expected service unavailable error response, got {other:?}"),
    }
}

#[test]
fn frame_decoder_enforces_limit_without_newline_and_poisons_state() {
    let mut decoder = FrameDecoder::with_max_frame_bytes(32);
    let oversized = vec![b'a'; 33];
    assert_eq!(
        decoder.push(&oversized),
        Err(CodecError::FrameTooLarge { limit: 32 })
    );
    // 超限后必须保持 poisoned 状态，防止继续吞噬后续输入。
    assert_eq!(
        decoder.push(b"{}\n"),
        Err(CodecError::FrameTooLarge { limit: 32 })
    );
    assert_eq!(MAX_FRAME_BYTES, 1024 * 1024);
}

#[test]
fn frame_decoder_rejects_empty_lines_and_reports_truncated_buffer() {
    let mut decoder = FrameDecoder::new();
    assert_eq!(decoder.push(b"   \r\n"), Err(CodecError::EmptyFrame));
    assert!(decoder.push(br#"{"jsonrpc":"2.0""#).unwrap().is_empty());
    assert!(decoder.has_buffered_data());
}

#[test]
fn malformed_frames_are_classified_without_response_loops() {
    // stdout 混入普通日志 -> ParseError 且 id 为 null。
    match decode_line_classified(b"INFO server started") {
        IncomingFrameClass::MalformedRequest { id, error } => {
            assert_eq!(id, ResponseId::Null);
            assert_eq!(error.error_code(), ErrorCode::ParseError);
        }
        other => panic!("expected parse error, got {other:?}"),
    }

    // 批处理数组、错误 jsonrpc 版本、空 id 与数字 id -> InvalidRequest。
    let bad_requests: &[(&[u8], ResponseId)] = &[
        (
            br#"[{"jsonrpc":"2.0","id":"h-1","method":"plugin.activate"}]"#,
            ResponseId::Null,
        ),
        (
            br#"{"jsonrpc":"1.0","id":"h-1","method":"plugin.activate"}"#,
            ResponseId::Id(RequestId::new("h-1").unwrap()),
        ),
        (
            br#"{"jsonrpc":"2.0","id":"","method":"plugin.activate"}"#,
            ResponseId::Null,
        ),
        (
            br#"{"jsonrpc":"2.0","id":1,"method":"plugin.activate"}"#,
            ResponseId::Null,
        ),
    ];
    for (raw, expected_id) in bad_requests {
        match decode_line_classified(raw) {
            IncomingFrameClass::MalformedRequest { id, error } => {
                assert_eq!(&id, expected_id);
                assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
            }
            other => panic!("expected invalid request for {raw:?}, got {other:?}"),
        }
    }

    // 损坏响应绝不能触发回包循环。
    let bad_responses: &[&[u8]] = &[
        br#"{"jsonrpc":"2.0","id":"p-1","result":{},"error":{"code":-32603,"message":"oops"}}"#,
        br#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
        br#"{"jsonrpc":"2.0","id":"p-1","error":{"code":"bad","message":"oops"}}"#,
    ];
    for raw in bad_responses {
        match decode_line_classified(raw) {
            IncomingFrameClass::MalformedResponse { .. } => {}
            other => panic!("expected malformed response for {raw:?}, got {other:?}"),
        }
    }
}

#[test]
fn version_negotiation_and_call_chain_guard() {
    assert_eq!(
        ProtocolVersion::negotiate(ProtocolVersion::new(1, 3), ProtocolVersion::new(1, 0)),
        Some(ProtocolVersion::new(1, 0))
    );
    assert_eq!(
        ProtocolVersion::negotiate(ProtocolVersion::new(2, 0), ProtocolVersion::new(1, 9)),
        None
    );
    assert!("1.0.0".parse::<ProtocolVersion>().is_err());
    assert!("+1.0".parse::<ProtocolVersion>().is_err());

    let chain = CallChain::new()
        .enter("packages.list")
        .unwrap()
        .enter("provider.npm.list")
        .unwrap();
    let err = chain.enter("packages.list").unwrap_err();
    assert_eq!(err.error_code(), ErrorCode::CallCycle);
    assert!(!err.error_code().is_retryable());
}

#[test]
fn in_flight_table_handles_ooo_completion_duplicates_capacity_and_drain() {
    let mut host_ids = IdGenerator::new(Direction::Host);
    let id1 = host_ids.next_id().unwrap();
    let id2 = host_ids.next_id().unwrap();
    let id3 = host_ids.next_id().unwrap();
    assert_eq!(id1.as_str(), "h-1");
    assert_eq!(id2.as_str(), "h-2");
    assert_eq!(RequestId::new("h-01").unwrap().direction(), None);

    let mut table = InFlightTable::new("s7", Direction::Host, 2);
    table.insert(id1.clone(), "first").unwrap();
    assert_eq!(
        table.insert(id1.clone(), "dup").unwrap_err().error_code(),
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        table
            .insert(RequestId::new("p-1").unwrap(), "wrong-dir")
            .unwrap_err()
            .error_code(),
        ErrorCode::InvalidRequest
    );
    table.insert(id2.clone(), "second").unwrap();
    assert_eq!(
        table.insert(id3, "overflow").unwrap_err().error_code(),
        ErrorCode::QueueFull
    );

    // 允许逆序完成，并记录重复响应。
    assert_eq!(table.complete(&id2), Some("second"));
    assert_eq!(table.complete(&id2), None);
    assert_eq!(table.metrics().late_or_duplicate_responses, 1);

    // 客户端主动移除超时请求不计重复，迟到回包到达时计为 late。
    assert_eq!(table.remove(&id1), Some("first"));
    assert_eq!(table.metrics().late_or_duplicate_responses, 1);
    assert_eq!(table.complete(&id1), None);
    assert_eq!(table.metrics().late_or_duplicate_responses, 2);

    // Drain 返回所有残留条目。
    let id4 = host_ids.next_id().unwrap();
    table.insert(id4.clone(), "pending").unwrap();
    let drained = table.drain();
    assert_eq!(drained, vec![(id4, "pending")]);
    assert!(table.is_empty());

    // 确认错误可重试策略约束。
    assert!(!ErrorCode::Timeout.is_retryable());
    assert!(!ErrorCode::Cancelled.is_retryable());
    assert!(ErrorCode::SessionClosed.is_retryable());
    assert!(ErrorCode::QueueFull.is_retryable());
}

#[test]
fn embedded_newlines_are_escaped_on_wire() {
    let msg = Message::Notification(nexora_protocol::Notification {
        method: "task.progress".to_owned(),
        params: json!({
            "task_id": "t1",
            "seq": 1,
            "stage": "scan",
            "message": "line1\nline2\r\nline3"
        }),
    });
    let frame = encode_frame(&msg).unwrap();
    assert_eq!(frame.iter().filter(|b| **b == b'\n').count(), 1);
    assert_eq!(frame.last().copied(), Some(b'\n'));
}

fn decode_all_messages(bytes: &[u8]) -> Vec<Message> {
    let mut decoder = FrameDecoder::new();
    let mut out = Vec::new();
    for line in decoder.push(bytes).unwrap() {
        out.push(decode_line(&line).unwrap());
    }
    assert!(!decoder.has_buffered_data());
    out
}
