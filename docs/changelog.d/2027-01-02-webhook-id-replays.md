- **A Standard Webhooks delivery sent twice is published once.** An endpoint drops a signed delivery whose
  `webhook-id` it took in the last five minutes, answering 200. The signature's timestamp is good for that long, so
  before this, someone who captured a delivery could replay it (sc-12459, from a security review).
