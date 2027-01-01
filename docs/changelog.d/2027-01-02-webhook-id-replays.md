- **A Standard Webhooks delivery sent twice is published once.** An endpoint drops a signed delivery whose
  `webhook-id` it took in the last ten minutes, answering 200: as long as a copy's signature could still verify, even
  from a sender whose clock runs ahead. Before this, someone who captured a delivery could replay it within its
  five-minute timestamp window (sc-12459, from a security review).
